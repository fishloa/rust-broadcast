use super::*;


/// The timescale of an RTP hint track (`tims`, §9.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TimescaleEntryBox {
    timescale: u32,
}

impl TimescaleEntryBox {
    /// Build one from its timescale.
    #[must_use]
    pub const fn new(timescale: u32) -> Self {
        Self { timescale }
    }

    /// The RTP timestamp clock frequency.
    #[must_use]
    pub const fn timescale(&self) -> u32 {
        self.timescale
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        crate::box_support::reject_past_fields(body, U32_LEN, "tims extra bytes")?;
        Ok(Self {
            timescale: Reader::at(body, 0).u32("tims timescale")?,
        })
    }
}

impl<'a> Parse<'a> for TimescaleEntryBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &TIMS, "expected tims")?.payload())
    }
}

impl Serialize for TimescaleEntryBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TimescaleEntryBox")?;
        let mut cursor = write_box_header(buf, &TIMS, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.timescale.to_be_bytes());
        cursor += U32_LEN;
        Ok(cursor)
    }
}

macro_rules! signed_offset_box {
    ($( $ty:ident , $fourcc:expr , $accessor:ident , $doc:literal ),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
            #[cfg_attr(feature = "serde", derive(serde::Serialize))]
            #[non_exhaustive]
            pub struct $ty {
                offset: i32,
            }

            impl $ty {
                /// Build one from its signed offset.
                #[must_use]
                pub const fn new(offset: i32) -> Self {
                    Self { offset }
                }

                /// The signed offset.
                #[must_use]
                pub const fn $accessor(&self) -> i32 {
                    self.offset
                }

                /// Parse the payload after the 8-byte box header.
                pub fn parse_body(body: &[u8]) -> Result<Self> {
                    crate::box_support::reject_past_fields(
                        body,
                        U32_LEN,
                        concat!(stringify!($ty), " extra bytes"),
                    )?;
                    Ok(Self {
                        offset: Reader::at(body, 0).u32(stringify!($ty))? as i32,
                    })
                }
            }

            impl<'a> Parse<'a> for $ty {
                type Error = Error;

                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    Self::parse_body(typed_box(bytes, &$fourcc, concat!("expected ", stringify!($ty)))?.payload())
                }
            }

            impl Serialize for $ty {
                type Error = Error;

                fn serialized_len(&self) -> usize {
                    box_len(BOX_HEADER_MIN_SIZE + U32_LEN)
                }

                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    let need = self.serialized_len();
                    need_out(buf, need, stringify!($ty))?;
                    let mut cursor = write_box_header(buf, &$fourcc, need)?;
                    buf[cursor..cursor + U32_LEN].copy_from_slice(&self.offset.to_be_bytes());
                    cursor += U32_LEN;
                    Ok(cursor)
                }
            }
        )*
    };
}

signed_offset_box! {
    TimeOffsetBox, TSRO, offset, "The RTP timestamp offset (`tsro`, §9.1.2).",
    SequenceOffsetBox, SNRO, offset, "The RTP sequence-number offset (`snro`, §9.1.2).",
}

/// RTP timestamp synchrony (`tssy`, §9.4.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TimestampSynchronyBox {
    reserved: u8,
    timestamp_sync: u8,
}

impl TimestampSynchronyBox {
    /// Build one from its `timestamp_sync` value, reserved bits zero.
    #[must_use]
    pub const fn new(timestamp_sync: u8) -> Self {
        Self {
            reserved: 0,
            timestamp_sync,
        }
    }

    /// The six reserved bits, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `timestamp_sync` (0, 1 or 2; 3 is reserved).
    #[must_use]
    pub const fn timestamp_sync(&self) -> u8 {
        self.timestamp_sync
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U8_LEN, "tssy")?;
        Ok(Self {
            reserved: body[0] >> TSSY_RESERVED_SHIFT,
            timestamp_sync: body[0] & TSSY_SYNC_MASK,
        })
    }
}

impl<'a> Parse<'a> for TimestampSynchronyBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &TSSY, "expected tssy")?.payload())
    }
}

impl Serialize for TimestampSynchronyBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TimestampSynchronyBox")?;
        let mut cursor = write_box_header(buf, &TSSY, need)?;
        let reserved = fit_mask(
            self.reserved,
            TSSY_RESERVED_MASK >> TSSY_RESERVED_SHIFT,
            "reserved",
        )? << TSSY_RESERVED_SHIFT;
        buf[cursor] = reserved | fit_mask(self.timestamp_sync, TSSY_SYNC_MASK, "timestamp_sync")?;
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// The SSRC of a received RTP stream (`rssr`, §9.4.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReceivedSsrcBox {
    ssrc: u32,
}

impl ReceivedSsrcBox {
    /// Build one from its SSRC.
    #[must_use]
    pub const fn new(ssrc: u32) -> Self {
        Self { ssrc }
    }

    /// The received SSRC.
    #[must_use]
    pub const fn ssrc(&self) -> u32 {
        self.ssrc
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        Ok(Self {
            ssrc: Reader::at(body, 0).u32("rssr SSRC")?,
        })
    }
}

impl<'a> Parse<'a> for ReceivedSsrcBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &RSSR, "expected rssr")?.payload())
    }
}

impl Serialize for ReceivedSsrcBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ReceivedSsrcBox")?;
        let mut cursor = write_box_header(buf, &RSSR, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.ssrc.to_be_bytes());
        cursor += U32_LEN;
        Ok(cursor)
    }
}

/// A raw RTP header extension (`rtpx`, §9.4.1.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpHdrExtBox {
    data: Vec<u8>,
}

impl RtpHdrExtBox {
    /// Build one from the raw extension bytes.
    #[must_use]
    pub fn new(data: &[u8]) -> Self {
        Self {
            data: data.to_vec(),
        }
    }

    /// The application-specific extension bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        Ok(Self {
            data: body.to_vec(),
        })
    }
}

impl<'a> Parse<'a> for RtpHdrExtBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &RTPX, "expected rtpx")?.payload())
    }
}

impl Serialize for RtpHdrExtBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RtpHdrExtBox")?;
        let mut cursor = write_box_header(buf, &RTPX, need)?;
        buf[cursor..cursor + self.data.len()].copy_from_slice(&self.data);
        cursor += self.data.len();
        Ok(cursor)
    }
}

/// The received CSRC list (`rcsr`, §9.4.1.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReceivedCsrcBox {
    csrc: Vec<u32>,
}

impl ReceivedCsrcBox {
    /// Build one from the CSRC values.
    #[must_use]
    pub fn new(csrc: Vec<u32>) -> Self {
        Self { csrc }
    }

    /// The CSRC values, in header order.
    #[must_use]
    pub fn csrc(&self) -> &[u32] {
        &self.csrc
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        if !body.len().is_multiple_of(U32_LEN) {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                body.len().next_multiple_of(U32_LEN),
                body.len(),
                "rcsr CSRC list",
            )));
        }
        let mut csrc = Vec::with_capacity(body.len() / U32_LEN);
        for chunk in body.chunks_exact(U32_LEN) {
            let mut word = [0u8; U32_LEN];
            word.copy_from_slice(chunk);
            csrc.push(u32::from_be_bytes(word));
        }
        Ok(Self { csrc })
    }
}

impl<'a> Parse<'a> for ReceivedCsrcBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &RCSR, "expected rcsr")?.payload())
    }
}

impl Serialize for ReceivedCsrcBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.csrc.len() * U32_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ReceivedCsrcBox")?;
        let mut cursor = write_box_header(buf, &RCSR, need)?;
        for value in &self.csrc {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&value.to_be_bytes());
            cursor += U32_LEN;
        }
        Ok(cursor)
    }
}

/// One child of an SRTP process box, in wire order (§9.1.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SrtpProcessChild {
    /// The scheme type box (`schm`, §13.4.5).
    SchemeType(crate::cenc::SchemeTypeBox),
    /// The scheme information box (`schi`, §13.4.7).
    SchemeInformation(crate::cenc::SchemeInformationBox),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for SrtpProcessChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::SchemeType(b) => b.serialized_len(),
            Self::SchemeInformation(b) => b.serialized_len(),
            Self::Opaque(o) => o.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::SchemeType(b) => b.serialize_into(buf),
            Self::SchemeInformation(b) => b.serialize_into(buf),
            Self::Opaque(o) => o.serialize_into(buf),
        }
    }
}

/// The SRTP process box (`srpp`, §9.1.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SrtpProcessBox {
    version: u8,
    flags: u32,
    encryption_algorithm_rtp: u32,
    encryption_algorithm_rtcp: u32,
    integrity_algorithm_rtp: u32,
    integrity_algorithm_rtcp: u32,
    children: Vec<SrtpProcessChild>,
}

impl SrtpProcessBox {
    /// Build one from its four algorithm identifiers, with no scheme boxes.
    #[must_use]
    pub const fn new(
        encryption_algorithm_rtp: u32,
        encryption_algorithm_rtcp: u32,
        integrity_algorithm_rtp: u32,
        integrity_algorithm_rtcp: u32,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            encryption_algorithm_rtp,
            encryption_algorithm_rtcp,
            integrity_algorithm_rtp,
            integrity_algorithm_rtcp,
            children: Vec::new(),
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `encryption_algorithm_rtp`.
    #[must_use]
    pub const fn encryption_algorithm_rtp(&self) -> u32 {
        self.encryption_algorithm_rtp
    }

    /// `encryption_algorithm_rtcp`.
    #[must_use]
    pub const fn encryption_algorithm_rtcp(&self) -> u32 {
        self.encryption_algorithm_rtcp
    }

    /// `integrity_algorithm_rtp`.
    #[must_use]
    pub const fn integrity_algorithm_rtp(&self) -> u32 {
        self.integrity_algorithm_rtp
    }

    /// `integrity_algorithm_rtcp`.
    #[must_use]
    pub const fn integrity_algorithm_rtcp(&self) -> u32 {
        self.integrity_algorithm_rtcp
    }

    /// The scheme type box, when present.
    #[must_use]
    pub fn scheme_type(&self) -> Option<&crate::cenc::SchemeTypeBox> {
        self.children.iter().find_map(|child| match child {
            SrtpProcessChild::SchemeType(b) => Some(b),
            _ => None,
        })
    }

    /// The scheme information box, when present.
    #[must_use]
    pub fn scheme_information(&self) -> Option<&crate::cenc::SchemeInformationBox> {
        self.children.iter().find_map(|child| match child {
            SrtpProcessChild::SchemeInformation(b) => Some(b),
            _ => None,
        })
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[SrtpProcessChild] {
        &self.children
    }

    /// Append a child.
    pub fn push(&mut self, child: SrtpProcessChild) {
        self.children.push(child);
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE + SRPP_FIXED_LEN, "srpp")?;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let encryption_algorithm_rtp =
            Reader::at(body, cursor).u32("srpp encryption_algorithm_rtp")?;
        cursor += U32_LEN;
        let encryption_algorithm_rtcp =
            Reader::at(body, cursor).u32("srpp encryption_algorithm_rtcp")?;
        cursor += U32_LEN;
        let integrity_algorithm_rtp =
            Reader::at(body, cursor).u32("srpp integrity_algorithm_rtp")?;
        cursor += U32_LEN;
        let integrity_algorithm_rtcp =
            Reader::at(body, cursor).u32("srpp integrity_algorithm_rtcp")?;
        cursor += U32_LEN;
        let mut children = Vec::new();
        for child in crate::box_types::BoxIter::new(&body[cursor..]) {
            let child = child?;
            children.push(if child.four_cc() == *b"schm" {
                let payload = child.payload();
                need_in(payload, FULLBOX_EXTRA_SIZE, "srpp schm")?;
                SrtpProcessChild::SchemeType(crate::cenc::SchemeTypeBox::parse_body(
                    &payload[FULLBOX_EXTRA_SIZE..],
                    payload[0],
                    Reader::at(payload, 1).u24("u24 field")? & FULLBOX_FLAGS_MASK,
                )?)
            } else if child.four_cc() == *b"schi" {
                SrtpProcessChild::SchemeInformation(crate::cenc::SchemeInformationBox::parse(
                    child.bytes,
                )?)
            } else {
                SrtpProcessChild::Opaque(opaque_from_child(&child))
            });
        }
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, 1).u24("u24 field")? & FULLBOX_FLAGS_MASK,
            encryption_algorithm_rtp,
            encryption_algorithm_rtcp,
            integrity_algorithm_rtp,
            integrity_algorithm_rtcp,
            children,
        })
    }
}

impl<'a> Parse<'a> for SrtpProcessBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &SRPP, "expected srpp")?.payload())
    }
}

impl Serialize for SrtpProcessBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + SRPP_FIXED_LEN
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SrtpProcessBox")?;
        let mut cursor = write_full_box_header(buf, &SRPP, need, self.version, self.flags, false)?;
        for value in [
            self.encryption_algorithm_rtp,
            self.encryption_algorithm_rtcp,
            self.integrity_algorithm_rtp,
            self.integrity_algorithm_rtcp,
        ] {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&value.to_be_bytes());
            cursor += U32_LEN;
        }
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// §9.3.3 MPEG-2 TS entry children
// ---------------------------------------------------------------------------

macro_rules! ts_section_box {
    ($( $ty:ident , $fourcc:expr , $doc:literal ),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, PartialEq, Eq, Default)]
            #[cfg_attr(feature = "serde", derive(serde::Serialize))]
            #[non_exhaustive]
            pub struct $ty {
                reserved: u8,
                pid: u16,
                section_data: Vec<u8>,
            }

            impl $ty {
                /// Build one from a PID and its table sections.
                #[must_use]
                pub fn new(pid: u16, section_data: &[u8]) -> Self {
                    Self {
                        reserved: 0,
                        pid,
                        section_data: section_data.to_vec(),
                    }
                }

                /// The three reserved bits, carried as read.
                #[must_use]
                pub const fn reserved(&self) -> u8 {
                    self.reserved
                }

                /// The PID the sections were extracted from.
                #[must_use]
                pub const fn pid(&self) -> u16 {
                    self.pid
                }

                /// The complete table sections, concatenated.
                #[must_use]
                pub fn section_data(&self) -> &[u8] {
                    &self.section_data
                }

                /// Parse the payload after the 8-byte box header.
                pub fn parse_body(body: &[u8]) -> Result<Self> {
                    need_in(body, U16_LEN, stringify!($ty))?;
                    let word = Reader::at(body, 0).u16(stringify!($ty))?;
                    Ok(Self {
                        reserved: ((word & RESERVED3_MASK) >> RESERVED3_SHIFT) as u8,
                        pid: word & PID_MASK,
                        section_data: body[U16_LEN..].to_vec(),
                    })
                }
            }

            impl<'a> Parse<'a> for $ty {
                type Error = Error;

                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    Self::parse_body(typed_box(bytes, &$fourcc, concat!("expected ", stringify!($ty)))?.payload())
                }
            }

            impl Serialize for $ty {
                type Error = Error;

                fn serialized_len(&self) -> usize {
                    box_len(BOX_HEADER_MIN_SIZE + U16_LEN + self.section_data.len())
                }

                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    let need = self.serialized_len();
                    need_out(buf, need, stringify!($ty))?;
                    let mut cursor = write_box_header(buf, &$fourcc, need)?;
                    let reserved = fit_u16(usize::from(self.reserved), "reserved")?;
                    let word = (fit_mask(reserved, RESERVED3_MASK >> RESERVED3_SHIFT, "reserved")?
                        << RESERVED3_SHIFT)
                        | fit_mask(self.pid, PID_MASK, "PID")?;
                    buf[cursor..cursor + U16_LEN].copy_from_slice(&word.to_be_bytes());
                    cursor += U16_LEN;
                    buf[cursor..cursor + self.section_data.len()]
                        .copy_from_slice(&self.section_data);
                    cursor += self.section_data.len();
                    Ok(cursor)
                }
            }
        )*
    };
}

ts_section_box! {
    PatBox, TPAT, "The PAT sections a MPEG-2 TS hint track describes (`tPAT`, §9.3.3.2).",
    PmtBox, TPMT, "One PMT's sections a MPEG-2 TS hint track describes (`tPMT`, §9.3.3.2).",
    ObjectDescriptorBox, TOD, "The MPEG-2 OD sections a hint track describes (`tOD `, §9.3.3.2).",
}

/// Four-CC of the MPEG-2 OD box (`tOD `, §9.3.3.2).
pub const TOD: [u8; BOX_TYPE_SIZE] = *b"tOD ";
/// Four-CC of the RTP timestamp offset TLV (`rtpo`, §9.1.3.2).
pub const RTPO: [u8; BOX_TYPE_SIZE] = *b"rtpo";
/// Four-CC of the SRTP rollover counter box (`sroc`, §9.4.3.2.3).
pub const SROC: [u8; BOX_TYPE_SIZE] = *b"sroc";

/// The RTP timestamp offset TLV (`rtpo`) — §9.1.3.2.
///
/// The clause states the single field ("a 32-bit signed integer offset to the
/// actual RTP timestamp") without a class block; the box carries exactly that
/// `int(32)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpoOffsetBox {
    offset: i32,
}

impl RtpoOffsetBox {
    /// Build one from the signed offset.
    #[must_use]
    pub const fn new(offset: i32) -> Self {
        Self { offset }
    }

    /// The signed RTP timestamp offset.
    #[must_use]
    pub const fn offset(self) -> i32 {
        self.offset
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U32_LEN, "rtpo")?;
        Ok(Self {
            offset: Reader::at(body, 0).u32("rtpo")? as i32,
        })
    }

    /// Parse the whole box.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != RTPO {
            return Err(Error::UnexpectedBox { expected: "rtpo" });
        }
        Self::parse_body(item.body)
    }
}

impl<'a> Parse<'a> for RtpoOffsetBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for RtpoOffsetBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RtpoOffsetBox")?;
        let mut cursor = write_box_header(buf, &RTPO, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.offset.to_be_bytes());
        cursor += U32_LEN;
        Ok(cursor)
    }
}

/// The SRTP rollover counter box (`sroc`) — §9.4.3.2.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RolloverCounterBox {
    rollover_counter: u32,
}

impl RolloverCounterBox {
    /// Build one from the ROC value.
    #[must_use]
    pub const fn new(rollover_counter: u32) -> Self {
        Self { rollover_counter }
    }

    /// The non-zero ROC value.
    #[must_use]
    pub const fn rollover_counter(self) -> u32 {
        self.rollover_counter
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U32_LEN, "sroc")?;
        Ok(Self {
            rollover_counter: Reader::at(body, 0).u32("sroc")?,
        })
    }

    /// Parse the whole box.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != SROC {
            return Err(Error::UnexpectedBox { expected: "sroc" });
        }
        Self::parse_body(item.body)
    }
}

impl<'a> Parse<'a> for RolloverCounterBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for RolloverCounterBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RolloverCounterBox")?;
        let mut cursor = write_box_header(buf, &SROC, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.rollover_counter.to_be_bytes());
        cursor += U32_LEN;
        Ok(cursor)
    }
}

/// The sample-time derivation method for one PID (`tsti`, §9.3.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TsTimingBox {
    timing_derivation_method: u8,
    reserved: u8,
    pid: u16,
}

impl TsTimingBox {
    /// Build one from its method and PID, reserved bits zero.
    #[must_use]
    pub const fn new(timing_derivation_method: u8, pid: u16) -> Self {
        Self {
            timing_derivation_method,
            reserved: 0,
            pid,
        }
    }

    /// 0 for reception time, 1 for piecewise linearity between PCRs.
    #[must_use]
    pub const fn timing_derivation_method(&self) -> u8 {
        self.timing_derivation_method
    }

    /// The two reserved bits, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The PID the method applies to.
    #[must_use]
    pub const fn pid(&self) -> u16 {
        self.pid
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U16_LEN, "tsti")?;
        let word = Reader::at(body, 0).u16("tsti")?;
        Ok(Self {
            timing_derivation_method: (word >> TSTI_METHOD_SHIFT) as u8,
            reserved: ((word & TSTI_RESERVED_MASK) >> TSTI_RESERVED_SHIFT) as u8,
            pid: word & PID_MASK,
        })
    }
}

impl<'a> Parse<'a> for TsTimingBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &TSTI, "expected tsti")?.payload())
    }
}

impl Serialize for TsTimingBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U16_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TsTimingBox")?;
        let mut cursor = write_box_header(buf, &TSTI, need)?;
        let method = fit_u16(
            usize::from(self.timing_derivation_method),
            "timing_derivation_method",
        )?;
        let reserved = fit_u16(usize::from(self.reserved), "reserved")?;
        let word = (fit_mask(
            method,
            TSTI_METHOD_MASK >> TSTI_METHOD_SHIFT,
            "timing_derivation_method",
        )? << TSTI_METHOD_SHIFT)
            | (fit_mask(
                reserved,
                TSTI_RESERVED_MASK >> TSTI_RESERVED_SHIFT,
                "reserved",
            )? << TSTI_RESERVED_SHIFT)
            | fit_mask(self.pid, PID_MASK, "PID")?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&word.to_be_bytes());
        cursor += U16_LEN;
        Ok(cursor)
    }
}

/// The initial sample time of a MPEG-2 TS hint track (`istm`, §9.3.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct InitialSampleTimeBox {
    initial_sample_time: u32,
    reserved: u32,
}

impl InitialSampleTimeBox {
    /// Build one from its initial sample time, reserved zero.
    #[must_use]
    pub const fn new(initial_sample_time: u32) -> Self {
        Self {
            initial_sample_time,
            reserved: 0,
        }
    }

    /// `initialsampletime`.
    #[must_use]
    pub const fn initial_sample_time(&self) -> u32 {
        self.initial_sample_time
    }

    /// The reserved word, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U32_LEN + U32_LEN, "istm")?;
        Ok(Self {
            initial_sample_time: Reader::at(body, 0).u32("istm initialsampletime")?,
            reserved: Reader::at(body, U32_LEN).u32("istm reserved")?,
        })
    }
}

impl<'a> Parse<'a> for InitialSampleTimeBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(typed_box(bytes, &ISTM, "expected istm")?.payload())
    }
}

impl Serialize for InitialSampleTimeBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN + U32_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "InitialSampleTimeBox")?;
        let mut cursor = write_box_header(buf, &ISTM, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.initial_sample_time.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.reserved.to_be_bytes());
        cursor += U32_LEN;
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ReceivedCryptoContextIdBox (§9.4.3.2.2)
// ---------------------------------------------------------------------------

/// `ip_version` of a [`ReceivedCryptoContextIdBox`] (§9.4.3.2.2).
///
/// Spec-only: implemented from ISO/IEC 14496-12:2026, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ReceivedCryptoIpVersion {
    /// IPv4: a 32-bit `destIP`.
    V4,
    /// IPv6: the standard prints a 64-bit `destIP` (see the box's doc).
    V6,
}

impl ReceivedCryptoIpVersion {
    /// The spec label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::V4 => "4",
            Self::V6 => "6",
        }
    }
}

broadcast_core::impl_spec_display!(ReceivedCryptoIpVersion);

/// The `destIP` of a [`ReceivedCryptoContextIdBox`], sized by `ip_version`.
/// The IPv6 arm keeps the standard's printed `unsigned int(64)` width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ReceivedCryptoDestination {
    /// A 32-bit IPv4 destination address.
    V4(u32),
    /// A 64-bit IPv6 destination as printed in the standard.
    V6(u64),
}

impl ReceivedCryptoDestination {
    /// The spec label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::V4(_) => "4",
            Self::V6(_) => "6",
        }
    }
}

broadcast_core::impl_spec_display!(ReceivedCryptoDestination);

/// `ccid`, the ReceivedCryptoContextIdBox (ISO/IEC 14496-12:2026
/// §9.4.3.2.2). A plain Box in the `additionaldata` of an SRTP reception
/// hint sample entry (`rsrp`).
///
/// The standard prints `unsigned int(64) destIP` for the IPv6 case, even
/// though an IPv6 address is 128 bits; this type follows the printed
/// standard exactly and carries 8 bytes. OMA DRM's `ccid` in `udta` is a
/// different layout and is typed by [`crate::oma_drm::ContentIdBox`].
///
/// Spec-only: implemented from ISO/IEC 14496-12:2026, not yet verified
/// against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReceivedCryptoContextIdBox {
    dest_port: u16,
    dest_ip: ReceivedCryptoDestination,
}

impl ReceivedCryptoContextIdBox {
    /// Build a `ccid` from its destination port and typed destination IP.
    /// `ip_version` is derived from the destination variant, so the two can
    /// never disagree.
    #[must_use]
    pub const fn new(dest_port: u16, dest_ip: ReceivedCryptoDestination) -> Self {
        Self { dest_port, dest_ip }
    }

    /// `destPort` of the SRTP session.
    #[must_use]
    pub const fn dest_port(&self) -> u16 {
        self.dest_port
    }

    /// `ip_version` (4 or 6), derived from `destIP`.
    #[must_use]
    pub const fn ip_version(&self) -> ReceivedCryptoIpVersion {
        match self.dest_ip {
            ReceivedCryptoDestination::V4(_) => ReceivedCryptoIpVersion::V4,
            ReceivedCryptoDestination::V6(_) => ReceivedCryptoIpVersion::V6,
        }
    }

    /// `destIP`: 4 bytes for IPv4, 8 for IPv6 as printed.
    #[must_use]
    pub const fn dest_ip(&self) -> ReceivedCryptoDestination {
        self.dest_ip
    }
}

impl<'a> Parse<'a> for ReceivedCryptoContextIdBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != CCID {
            return Err(Error::UnexpectedBox { expected: "ccid" });
        }
        need_in(item.body, U16_LEN + U8_LEN, "ip_version")?;
        let ip_version_byte = item.body.get(U16_LEN).copied();
        let ip_len = match ip_version_byte {
            Some(IP_VERSION_V4) => U32_LEN,
            Some(IP_VERSION_V6) => U64_LEN,
            _ => {
                return Err(Error::InvalidValue(
                    broadcast_core::error::InvalidValue::new(
                        "ip_version",
                        u64::from(ip_version_byte.unwrap_or(0)),
                        "must be 4 or 6",
                    ),
                ));
            }
        };
        if item.body.len() != U16_LEN + U8_LEN + ip_len {
            return Err(Error::InvalidInput(
                "ccid body length does not match ip_version",
            ));
        }
        Ok(Self {
            dest_port: Reader::at(item.body, 0).u16("destPort")?,
            dest_ip: match ip_version_byte {
                Some(IP_VERSION_V4) => ReceivedCryptoDestination::V4(
                    Reader::at(item.body, U16_LEN + U8_LEN).u32("destIP")?,
                ),
                _ => ReceivedCryptoDestination::V6(
                    Reader::at(item.body, U16_LEN + U8_LEN).u64("destIP")?,
                ),
            },
        })
    }
}

impl Serialize for ReceivedCryptoContextIdBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let ip_len = match self.dest_ip {
            ReceivedCryptoDestination::V4(_) => U32_LEN,
            ReceivedCryptoDestination::V6(_) => U64_LEN,
        };
        box_len(BOX_HEADER_MIN_SIZE + U16_LEN + U8_LEN + ip_len)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ReceivedCryptoContextIdBox")?;
        let mut cursor = write_box_header(buf, &CCID, need)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.dest_port.to_be_bytes());
        cursor += U16_LEN;
        match self.dest_ip {
            ReceivedCryptoDestination::V4(value) => {
                buf[cursor] = IP_VERSION_V4;
                cursor += U8_LEN;
                buf[cursor..cursor + U32_LEN].copy_from_slice(&value.to_be_bytes());
                cursor += U32_LEN;
            }
            ReceivedCryptoDestination::V6(value) => {
                buf[cursor] = IP_VERSION_V6;
                cursor += U8_LEN;
                buf[cursor..cursor + U64_LEN].copy_from_slice(&value.to_be_bytes());
                cursor += U64_LEN;
            }
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Hint sample entries (§9.1.2, §9.2.3, §9.3.3, §9.4.1–9.4.4)
// ---------------------------------------------------------------------------
