//! SMPTE ST 2110-20:2022 uncompressed active video over RTP
//! (`private/specs/smpte_st2110-20_2022_uncompressed_video_rtp.pdf`,
//! transcribed in `private/specs-verified/smpte/st2110/st2110-20-video.md`),
//! the constrained form of RFC 4175 (`private/specs/rfc4175_rtp_uncompressed_video.txt`).
//!
//! * [`VideoPayload`] — the payload header of §6.1.4 (Extended Sequence
//!   Number, one to three Sample Row Data headers) with the Sample Row Data
//!   Segments of §6.2.1 and any trailing padding, parsed and written back
//!   byte for byte;
//! * [`pgroup`] — the pgroup sizes of §6.2.3 to §6.2.6 (Tables 1 to 4);
//! * [`VideoFormat`] — the geometry of a stream, from which a picture's rows
//!   and octets follow (§6.1.5, §6.2.1);
//! * [`packetise`] and [`depacketise`] — one frame, field or segment into
//!   packet plans under the General or Block Packing Mode (§6.3), and packets
//!   back into pictures;
//! * [`fmtp`] — the `a=fmtp` media type parameters of §7.
//!
//! A picture is held as its rows of pgroups, each row padded to a whole
//! pgroup (§6.2.1), rows in transmission order: the frame for progressive
//! video, one field or segment otherwise, and for 4:2:0 one row per pair of
//! luminance rows (§6.2.5).

pub mod fmtp;

use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use crate::header::RtpPacket;
use crate::ids::{ExtendedSeqNo, SeqNo};
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::damage::Damage;
use broadcast_core::error::{BufferTooShort, FieldOverflow, InvalidValue};
use broadcast_core::len::{check_limit, fit_bits, fit_u16, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};
use core::ops::Range;

fn invalid(field: &'static str, value: u64, reason: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(field, value, reason))
}

/// The RTP clock rate of every ST 2110-20 stream, in Hz (§6.1.3).
pub const RTP_CLOCK_RATE: u32 = 90_000;
/// The media subtype of the `a=rtpmap` line (§7.1).
pub const ENCODING_NAME: &str = "raw";
/// The Extended Sequence Number field (§6.1.4).
pub const EXTENDED_SEQUENCE_NUMBER_LEN: usize = 2;
/// One Sample Row Data header: Length, F + Row Number, C + Offset (§6.1.4).
pub const SRD_HEADER_LEN: usize = 6;
/// Sample Row Data headers one packet may carry (§6.2.1).
pub const MAX_SRD_HEADERS: usize = 3;
/// Width of the SRD Row Number and SRD Offset fields, in bits.
pub const SRD_POSITION_BITS: u32 = 15;
const FLAG_BIT: u16 = 1 << SRD_POSITION_BITS;
const POSITION_MASK: u16 = FLAG_BIT - 1;
/// Octets of one Block Packing Mode block (§6.3.3).
pub const BPM_BLOCK_OCTETS: usize = 180;
/// Blocks in a Block Packing Mode packet (§6.3.3).
pub const BPM_BLOCKS_PER_PACKET: usize = 7;
/// Sample data octets in every Block Packing Mode packet but the last.
pub const BPM_PAYLOAD_OCTETS: usize = BPM_BLOCK_OCTETS * BPM_BLOCKS_PER_PACKET;

/// One Sample Row Data header and its segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SrdSegment<'a> {
    /// F: the second field (or PsF segment) when set.
    pub field: bool,
    /// SRD Row Number (15 bits): the row within the field or frame, the first
    /// row of the pair for 4:2:0.
    pub row_number: u16,
    /// SRD Offset (15 bits): the horizontal position of the segment's first
    /// full-bandwidth sample.
    pub offset: u16,
    /// The segment; its length is the SRD Length.
    pub data: &'a [u8],
}

impl<'a> SrdSegment<'a> {
    /// A segment.
    #[must_use]
    pub const fn new(field: bool, row_number: u16, offset: u16, data: &'a [u8]) -> Self {
        Self {
            field,
            row_number,
            offset,
            data,
        }
    }
}

/// An ST 2110-20 RTP payload: the payload header of §6.1.4, the Sample Row
/// Data Segments in header order and any padding after the last (§6.2.1).
///
/// A payload whose only header has SRD Length 0 carries no row data; its one
/// segment is empty. ST 2110-20 caps a packet at three headers (§6.2.1) but
/// RFC 4175 §4.3, its base, does not, and RFC 4175 senders (`ffmpeg`) write
/// four: such a payload is read and written back like any other, and
/// [`packetise`] never plans one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VideoPayload<'a> {
    /// Extended Sequence Number: the high 16 bits of the 32-bit sequence
    /// number whose low 16 bits are the RTP header's (§6.1.2).
    pub extended_sequence_number: u16,
    /// The segments, at least one; the C bit of each header but the last is
    /// set.
    pub segments: Vec<SrdSegment<'a>>,
    /// Octets after the last segment (§6.2.1: the end of a field or frame).
    pub padding: &'a [u8],
}

impl<'a> VideoPayload<'a> {
    /// A payload with no padding.
    #[must_use]
    pub fn new(extended_sequence_number: u16, segments: Vec<SrdSegment<'a>>) -> Self {
        Self {
            extended_sequence_number,
            segments,
            padding: &[],
        }
    }

    /// The 32-bit sequence number of the packet carrying this payload.
    #[must_use]
    pub fn sequence_number(&self, rtp_sequence: SeqNo) -> ExtendedSeqNo {
        extended_sequence_number(self.extended_sequence_number, rtp_sequence)
    }
}

/// The 32-bit sequence number from its two halves (§6.1.2, §6.1.4).
#[must_use]
pub fn extended_sequence_number(high: u16, low: SeqNo) -> ExtendedSeqNo {
    ExtendedSeqNo::new((u32::from(high) << u16::BITS) | u32::from(u16::from(low)))
}

/// The two halves of a 32-bit sequence number: the Extended Sequence Number
/// field and the RTP header's sequence number.
#[must_use]
pub fn split_sequence_number(sequence: ExtendedSeqNo) -> (u16, SeqNo) {
    let [a, b, c, d] = sequence.get().to_be_bytes();
    (
        u16::from_be_bytes([a, b]),
        SeqNo::new(u16::from_be_bytes([c, d])),
    )
}

impl<'a> Parse<'a> for VideoPayload<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let extended_sequence_number = r.u16("ST 2110-20 Extended Sequence Number")?;
        let mut headers: Vec<(u16, bool, u16, u16)> = Vec::with_capacity(MAX_SRD_HEADERS);
        loop {
            let length = r.u16("ST 2110-20 SRD Length")?;
            let row = r.u16("ST 2110-20 SRD Row Number")?;
            let offset = r.u16("ST 2110-20 SRD Offset")?;
            headers.push((
                length,
                row & FLAG_BIT != 0,
                row & POSITION_MASK,
                offset & POSITION_MASK,
            ));
            if offset & FLAG_BIT == 0 {
                break;
            }
        }
        if headers.len() > 1 && headers.iter().any(|h| h.0 == 0) {
            return Err(invalid(
                "st2110_20_srd_length",
                0,
                "a zero SRD Length beside another header",
            ));
        }
        let mut segments = Vec::with_capacity(headers.len());
        for (length, field, row_number, offset) in headers {
            let data = r.bytes(usize::from(length), "ST 2110-20 Sample Row Data Segment")?;
            segments.push(SrdSegment::new(field, row_number, offset, data));
        }
        Ok(Self {
            extended_sequence_number,
            segments,
            padding: r.rest(),
        })
    }
}

impl Serialize for VideoPayload<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        EXTENDED_SEQUENCE_NUMBER_LEN
            + self.segments.len() * SRD_HEADER_LEN
            + self.segments.iter().map(|s| s.data.len()).sum::<usize>()
            + self.padding.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ST 2110-20 payload")?;
        let count = self.segments.len();
        if count == 0 {
            return Err(invalid(
                "st2110_20_srd_headers",
                0,
                "a payload carries at least one Sample Row Data header",
            ));
        }
        if count > 1 && self.segments.iter().any(|s| s.data.is_empty()) {
            return Err(invalid(
                "st2110_20_srd_length",
                0,
                "a zero SRD Length beside another header",
            ));
        }
        let mut w = Writer::new(buf);
        w.u16(
            self.extended_sequence_number,
            "ST 2110-20 Extended Sequence Number",
        )?;
        for (i, s) in self.segments.iter().enumerate() {
            let length = fit_u16(s.data.len(), "st2110_20_srd_length")?;
            let row = position(s.row_number, "st2110_20_srd_row_number")?;
            let offset = position(s.offset, "st2110_20_srd_offset")?;
            let continuation = i + 1 < count;
            w.u16(length, "ST 2110-20 SRD Length")?;
            w.u16(flagged(s.field, row), "ST 2110-20 SRD Row Number")?;
            w.u16(flagged(continuation, offset), "ST 2110-20 SRD Offset")?;
        }
        for s in &self.segments {
            w.bytes(s.data, "ST 2110-20 Sample Row Data Segment")?;
        }
        w.bytes(self.padding, "ST 2110-20 padding")?;
        Ok(len)
    }
}

fn position(value: u16, field: &'static str) -> core::result::Result<u16, FieldOverflow> {
    fit_bits(u64::from(value), SRD_POSITION_BITS, field).map(|_| value)
}

const fn flagged(flag: bool, value: u16) -> u16 {
    if flag { value | FLAG_BIT } else { value }
}

/// The `sampling` value of a stream (§7.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Sampling {
    /// `YCbCr-4:4:4`.
    YCbCr444,
    /// `YCbCr-4:2:2`.
    YCbCr422,
    /// `YCbCr-4:2:0`.
    YCbCr420,
    /// `CLYCbCr-4:4:4`.
    ClYCbCr444,
    /// `CLYCbCr-4:2:2`.
    ClYCbCr422,
    /// `CLYCbCr-4:2:0`.
    ClYCbCr420,
    /// `ICtCp-4:4:4`.
    ICtCp444,
    /// `ICtCp-4:2:2`.
    ICtCp422,
    /// `ICtCp-4:2:0`.
    ICtCp420,
    /// `RGB`.
    Rgb,
    /// `XYZ`.
    Xyz,
    /// `KEY`.
    Key,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum System {
    Full,
    Xyz,
    Half,
    Quarter,
    Key,
}

impl Sampling {
    /// Every value, in §7.4.1 order.
    pub const ALL: [Self; 12] = [
        Self::YCbCr444,
        Self::YCbCr422,
        Self::YCbCr420,
        Self::ClYCbCr444,
        Self::ClYCbCr422,
        Self::ClYCbCr420,
        Self::ICtCp444,
        Self::ICtCp422,
        Self::ICtCp420,
        Self::Rgb,
        Self::Xyz,
        Self::Key,
    ];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::YCbCr444 => "YCbCr-4:4:4",
            Self::YCbCr422 => "YCbCr-4:2:2",
            Self::YCbCr420 => "YCbCr-4:2:0",
            Self::ClYCbCr444 => "CLYCbCr-4:4:4",
            Self::ClYCbCr422 => "CLYCbCr-4:2:2",
            Self::ClYCbCr420 => "CLYCbCr-4:2:0",
            Self::ICtCp444 => "ICtCp-4:4:4",
            Self::ICtCp422 => "ICtCp-4:2:2",
            Self::ICtCp420 => "ICtCp-4:2:0",
            Self::Rgb => "RGB",
            Self::Xyz => "XYZ",
            Self::Key => "KEY",
        }
    }

    /// The value an SDP token names.
    #[must_use]
    pub fn from_name(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == token)
    }

    /// Whether this is a 4:2:0 system (§6.2.5).
    #[must_use]
    pub const fn is_420(&self) -> bool {
        matches!(self.system(), System::Quarter)
    }

    const fn system(&self) -> System {
        match self {
            Self::YCbCr444 | Self::ClYCbCr444 | Self::ICtCp444 | Self::Rgb => System::Full,
            Self::Xyz => System::Xyz,
            Self::YCbCr422 | Self::ClYCbCr422 | Self::ICtCp422 => System::Half,
            Self::YCbCr420 | Self::ClYCbCr420 | Self::ICtCp420 => System::Quarter,
            Self::Key => System::Key,
        }
    }
}

broadcast_core::impl_spec_display!(Sampling);

/// The `depth` value of a stream (§7.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Depth {
    /// `8`: 8-bit integer samples.
    Bits8,
    /// `10`: 10-bit integer samples.
    Bits10,
    /// `12`: 12-bit integer samples.
    Bits12,
    /// `16`: 16-bit integer samples.
    Bits16,
    /// `16f`: 16-bit floating-point samples.
    Float16,
}

impl Depth {
    /// Every value, in §7.4.2 order.
    pub const ALL: [Self; 5] = [
        Self::Bits8,
        Self::Bits10,
        Self::Bits12,
        Self::Bits16,
        Self::Float16,
    ];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Bits8 => "8",
            Self::Bits10 => "10",
            Self::Bits12 => "12",
            Self::Bits16 => "16",
            Self::Float16 => "16f",
        }
    }

    /// The value an SDP token names.
    #[must_use]
    pub fn from_name(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.name() == token)
    }
}

broadcast_core::impl_spec_display!(Depth);

/// A pgroup: the smallest octet-aligned group of samples (§6.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Pgroup {
    octets: u8,
    pixels: u8,
    rows: u8,
}

impl Pgroup {
    const fn of(octets: u8, pixels: u8, rows: u8) -> Self {
        Self {
            octets,
            pixels,
            rows,
        }
    }

    /// pgroup size in octets.
    #[must_use]
    pub const fn octets(&self) -> usize {
        self.octets as usize
    }

    /// pgroup coverage in pixels.
    #[must_use]
    pub const fn pixels(&self) -> usize {
        self.pixels as usize
    }

    /// Luminance rows the pgroup spans: 2 for 4:2:0, otherwise 1.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows as usize
    }

    /// Pixels of one row the pgroup covers.
    #[must_use]
    pub const fn pixels_per_row(&self) -> usize {
        self.pixels() / self.rows()
    }
}

const SINGLE: u8 = 1;
const PAIRED: u8 = 2;
const PICTURES_PER_FRAME: usize = 2;

const PGROUPS: [(System, Depth, Pgroup); 21] = [
    (System::Full, Depth::Bits8, Pgroup::of(3, 1, SINGLE)),
    (System::Full, Depth::Bits10, Pgroup::of(15, 4, SINGLE)),
    (System::Full, Depth::Bits12, Pgroup::of(9, 2, SINGLE)),
    (System::Full, Depth::Bits16, Pgroup::of(6, 1, SINGLE)),
    (System::Full, Depth::Float16, Pgroup::of(6, 1, SINGLE)),
    (System::Xyz, Depth::Bits12, Pgroup::of(9, 2, SINGLE)),
    (System::Xyz, Depth::Bits16, Pgroup::of(6, 1, SINGLE)),
    (System::Xyz, Depth::Float16, Pgroup::of(6, 1, SINGLE)),
    (System::Half, Depth::Bits8, Pgroup::of(4, 2, SINGLE)),
    (System::Half, Depth::Bits10, Pgroup::of(5, 2, SINGLE)),
    (System::Half, Depth::Bits12, Pgroup::of(6, 2, SINGLE)),
    (System::Half, Depth::Bits16, Pgroup::of(8, 2, SINGLE)),
    (System::Half, Depth::Float16, Pgroup::of(8, 2, SINGLE)),
    (System::Quarter, Depth::Bits8, Pgroup::of(6, 4, PAIRED)),
    (System::Quarter, Depth::Bits10, Pgroup::of(15, 8, PAIRED)),
    (System::Quarter, Depth::Bits12, Pgroup::of(9, 4, PAIRED)),
    (System::Key, Depth::Bits8, Pgroup::of(1, 1, SINGLE)),
    (System::Key, Depth::Bits10, Pgroup::of(5, 4, SINGLE)),
    (System::Key, Depth::Bits12, Pgroup::of(3, 2, SINGLE)),
    (System::Key, Depth::Bits16, Pgroup::of(2, 1, SINGLE)),
    (System::Key, Depth::Float16, Pgroup::of(2, 1, SINGLE)),
];

/// The pgroup of a sampling and depth (§6.2.3 Table 1, §6.2.4 Table 2,
/// §6.2.5 Table 3, §6.2.6 Table 4); `None` for a pair the tables do not list
/// (8- and 10-bit `XYZ`, 16-bit 4:2:0).
#[must_use]
pub fn pgroup(sampling: Sampling, depth: Depth) -> Option<Pgroup> {
    let system = sampling.system();
    PGROUPS
        .iter()
        .find(|(s, d, _)| *s == system && *d == depth)
        .map(|(_, _, p)| *p)
}

/// How the rows of a frame are sent (§7.3 `interlace`, `segmented`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Scan {
    /// One picture per frame.
    Progressive,
    /// Two fields per frame.
    Interlaced,
    /// Progressive segmented Frame: two segments per frame.
    Segmented,
}

impl Scan {
    /// The SDP parameter that signals it; `progressive` has none.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Progressive => "progressive",
            Self::Interlaced => "interlace",
            Self::Segmented => "segmented",
        }
    }
}

broadcast_core::impl_spec_display!(Scan);

/// The geometry of a stream: what a receiver needs to place a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VideoFormat {
    sampling: Sampling,
    depth: Depth,
    width: u16,
    height: u16,
    scan: Scan,
    pgroup: Pgroup,
    row_octets: usize,
}

/// The largest `width` and `height` (§7.2).
pub const MAX_DIMENSION: u16 = 32_767;

impl VideoFormat {
    /// A format.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a width or height outside `1..=32767`
    /// (§7.2), a sampling and depth with no pgroup, 4:2:0 that is not
    /// progressive (§6.2.5), or a picture too large to address.
    pub fn new(
        sampling: Sampling,
        depth: Depth,
        width: u16,
        height: u16,
        scan: Scan,
    ) -> Result<Self> {
        for (field, value) in [("st2110_20_width", width), ("st2110_20_height", height)] {
            if value == 0 || value > MAX_DIMENSION {
                return Err(invalid(field, u64::from(value), "outside 1..=32767"));
            }
        }
        let pgroup = pgroup(sampling, depth).ok_or_else(|| {
            invalid(
                "st2110_20_depth",
                0,
                "no pgroup for this sampling and depth",
            )
        })?;
        if sampling.is_420() && scan != Scan::Progressive {
            return Err(invalid(
                "st2110_20_scan",
                0,
                "4:2:0 applies to progressive video only",
            ));
        }
        let row_octets = usize::from(width)
            .div_ceil(pgroup.pixels_per_row())
            .checked_mul(pgroup.octets())
            .ok_or_else(|| invalid("st2110_20_width", u64::from(width), "row too long"))?;
        row_octets
            .checked_mul(usize::from(height))
            .ok_or_else(|| invalid("st2110_20_height", u64::from(height), "picture too large"))?;
        Ok(Self {
            sampling,
            depth,
            width,
            height,
            scan,
            pgroup,
            row_octets,
        })
    }

    /// The sampling.
    #[must_use]
    pub const fn sampling(&self) -> Sampling {
        self.sampling
    }

    /// The depth.
    #[must_use]
    pub const fn depth(&self) -> Depth {
        self.depth
    }

    /// Pixels per row.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Rows per frame.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// The scan.
    #[must_use]
    pub const fn scan(&self) -> Scan {
        self.scan
    }

    /// The pgroup.
    #[must_use]
    pub const fn pgroup(&self) -> Pgroup {
        self.pgroup
    }

    /// Octets of one row: whole pgroups, the last zero-filled (§6.2.1).
    #[must_use]
    pub const fn row_octets(&self) -> usize {
        self.row_octets
    }

    /// Luminance rows of the picture with this F bit: the frame, or for
    /// interlaced and PsF video the first field one more than the second when
    /// the height is odd (§6.1.5).
    #[must_use]
    pub fn lines(&self, field: bool) -> usize {
        let height = usize::from(self.height);
        match (self.scan, field) {
            (Scan::Progressive, _) => height,
            (_, false) => height.div_ceil(PICTURES_PER_FRAME),
            (_, true) => height / PICTURES_PER_FRAME,
        }
    }

    /// Rows of pgroups in the picture with this F bit.
    #[must_use]
    pub fn rows(&self, field: bool) -> usize {
        self.lines(field).div_ceil(self.pgroup.rows())
    }

    /// Octets of the picture with this F bit.
    #[must_use]
    pub fn picture_octets(&self, field: bool) -> usize {
        self.rows(field) * self.row_octets
    }

    /// The SRD Row Number of a row of pgroups.
    #[must_use]
    pub fn row_number(&self, row: usize) -> usize {
        row * self.pgroup.rows()
    }

    fn row_index(&self, row_number: u16, field: bool) -> Option<usize> {
        let row_number = usize::from(row_number);
        let index = row_number / self.pgroup.rows();
        (row_number.is_multiple_of(self.pgroup.rows()) && index < self.rows(field)).then_some(index)
    }

    fn placement(&self, segment: &SrdSegment<'_>) -> Option<Range<usize>> {
        if self.scan == Scan::Progressive && segment.field {
            return None;
        }
        let row = self.row_index(segment.row_number, segment.field)?;
        let offset = usize::from(segment.offset);
        let per_row = self.pgroup.pixels_per_row();
        if !offset.is_multiple_of(per_row)
            || !segment.data.len().is_multiple_of(self.pgroup.octets())
        {
            return None;
        }
        let start = offset / per_row * self.pgroup.octets();
        let end = start.checked_add(segment.data.len())?;
        (end <= self.row_octets).then(|| row * self.row_octets + start..row * self.row_octets + end)
    }
}

/// How a sender fills its packets (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Packing {
    /// General Packing Mode (§6.3.2): each payload, headers included, at most
    /// `max_payload_len` octets. The caller derives it from the prevailing UDP
    /// Size Limit of ST 2110-10 (§6.2.1), less the RTP header and any CSRC
    /// list or header extension it adds.
    General {
        /// The largest RTP payload.
        max_payload_len: usize,
    },
    /// Block Packing Mode (§6.3.3): 7 × 180 octets of sample data in every
    /// packet but the last.
    Block,
}

/// One segment of a planned packet: where it sits in the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlannedSegment {
    /// SRD Row Number.
    pub row_number: u16,
    /// SRD Offset.
    pub offset: u16,
    /// The segment's octets in the picture.
    pub range: Range<usize>,
}

/// One packet of a picture: its segments, in order, and whether it carries
/// the marker bit (§6.1.2: the last packet of the frame or field).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PacketPlan {
    /// One to three segments.
    pub segments: Vec<PlannedSegment>,
    /// The marker bit.
    pub marker: bool,
}

impl PacketPlan {
    /// The packet's payload over `picture`, the bytes `packetise` planned.
    ///
    /// # Errors
    ///
    /// [`Error::BufferTooShort`] when `picture` is shorter than the plan.
    pub fn payload<'a>(
        &self,
        extended_sequence_number: u16,
        field: bool,
        picture: &'a [u8],
    ) -> Result<VideoPayload<'a>> {
        let segments = self
            .segments
            .iter()
            .map(|s| {
                picture
                    .get(s.range.clone())
                    .map(|data| SrdSegment::new(field, s.row_number, s.offset, data))
                    .ok_or(Error::BufferTooShort(BufferTooShort::new(
                        s.range.end,
                        picture.len(),
                        "ST 2110-20 picture",
                    )))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(VideoPayload::new(extended_sequence_number, segments))
    }
}

/// Plan the packets of one picture of `picture_len` octets: the frame, or the
/// field or PsF segment `field` names.
///
/// Rows go top to bottom and left to right (§6.1.4), a row splits only at a
/// pgroup boundary (§6.2.2), and a packet takes the next row with the C bit
/// while it has room and fewer than three headers (§6.2.1, §6.3). A picture
/// with no rows is one packet whose only header has SRD Length 0.
///
/// # Errors
///
/// [`Error::InvalidValue`] when `field` is set for progressive video,
/// `picture_len` is not the format's picture size, the General budget cannot hold one pgroup after the headers, the
/// pgroup does not divide the Block payload, or a Block packet cannot reach
/// 7 × 180 octets within three headers.
pub fn packetise(
    format: &VideoFormat,
    field: bool,
    picture_len: usize,
    packing: Packing,
) -> Result<Vec<PacketPlan>> {
    if field && format.scan == Scan::Progressive {
        return Err(invalid(
            "st2110_20_field",
            1,
            "progressive video carries F = 0 (§6.1.4)",
        ));
    }
    if picture_len != format.picture_octets(field) {
        return Err(invalid(
            "st2110_20_picture_len",
            picture_len as u64,
            "not the format's picture size",
        ));
    }
    let octets = format.pgroup.octets();
    let (budget, header_cost) = match packing {
        Packing::General { max_payload_len } => {
            let budget = max_payload_len.saturating_sub(EXTENDED_SEQUENCE_NUMBER_LEN);
            if budget < SRD_HEADER_LEN + octets {
                return Err(invalid(
                    "st2110_20_max_payload_len",
                    max_payload_len as u64,
                    "no room for one pgroup after the payload header",
                ));
            }
            (budget, SRD_HEADER_LEN)
        }
        Packing::Block => {
            if !BPM_PAYLOAD_OCTETS.is_multiple_of(octets) {
                return Err(invalid(
                    "st2110_20_packing",
                    octets as u64,
                    "the pgroup does not divide the Block Packing Mode payload",
                ));
            }
            (BPM_PAYLOAD_OCTETS, 0)
        }
    };
    let rows = format.rows(field);
    let row_octets = format.row_octets;
    let per_row = format.pgroup.pixels_per_row();
    if rows == 0 {
        return Ok(vec![PacketPlan {
            segments: vec![PlannedSegment {
                row_number: 0,
                offset: 0,
                range: 0..0,
            }],
            marker: true,
        }]);
    }
    let mut plans = Vec::new();
    let (mut row, mut at) = (0usize, 0usize);
    while row < rows {
        let mut segments = Vec::with_capacity(MAX_SRD_HEADERS);
        let mut room = budget;
        while segments.len() < MAX_SRD_HEADERS && row < rows && room >= header_cost + octets {
            let take = (row_octets - at).min((room - header_cost) / octets * octets);
            let start = row * row_octets + at;
            segments.push(PlannedSegment {
                row_number: fit_u16(format.row_number(row), "st2110_20_srd_row_number")?,
                offset: fit_u16(at / octets * per_row, "st2110_20_srd_offset")?,
                range: start..start + take,
            });
            room -= header_cost + take;
            at += take;
            if at == row_octets {
                row += 1;
                at = 0;
            }
        }
        if packing == Packing::Block && row < rows && room != 0 {
            return Err(invalid(
                "st2110_20_packing",
                (budget - room) as u64,
                "three headers cannot fill a Block Packing Mode packet",
            ));
        }
        plans.push(PacketPlan {
            segments,
            marker: false,
        });
    }
    if let Some(last) = plans.last_mut() {
        last.marker = true;
    }
    Ok(plans)
}

/// One frame, field or PsF segment read back from its packets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Picture {
    /// The RTP timestamp its packets share (§6.1.3).
    pub timestamp: u32,
    /// The F bit of its segments.
    pub field: bool,
    /// Its rows of pgroups.
    pub data: Vec<u8>,
}

/// Every profile: an 8K (7680 × 4320) picture of 16-bit 4:4:4 samples,
/// 6 octets a pixel (§6.2.3 Table 1), the largest raster in common
/// production use.
const PICTURE_OCTETS_CAP: usize = 7680 * 4320 * 6;

/// The caller's bounds for [`depacketise`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DepacketiseLimits {
    /// The largest picture [`depacketise`] will hold. The format comes from
    /// the sender's SDP, where `width` and `height` may each be 32767 (§7.2).
    pub max_picture_octets: usize,
}

impl DepacketiseLimits {
    /// The [`broadcast_core::Profile`] preset; replace the field with
    /// [`with_max_picture_octets`](Self::with_max_picture_octets).
    #[must_use]
    pub const fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self {
            max_picture_octets: PICTURE_OCTETS_CAP,
        }
    }

    /// Replace the picture cap.
    #[must_use]
    pub const fn with_max_picture_octets(mut self, value: usize) -> Self {
        self.max_picture_octets = value;
        self
    }
}

const MALFORMED_WHAT: &str = "ST 2110-20 picture with a malformed payload header";
const LOST_WHAT: &str = "ST 2110-20 picture with a lost RTP packet";
const MISPLACED_WHAT: &str =
    "ST 2110-20 picture with a segment outside the format's geometry or before the previous one";
const MISSING_WHAT: &str = "ST 2110-20 picture whose segments skip rows or pixels";
const UNMARKED_WHAT: &str = "ST 2110-20 picture that ended without its marker packet";
const SHORT_WHAT: &str = "ST 2110-20 picture whose marker packet came before it was filled";

struct Building {
    timestamp: u32,
    field: bool,
    data: Vec<u8>,
    fault: Option<&'static str>,
}

impl Building {
    fn place(&mut self, format: &VideoFormat, segment: &SrdSegment<'_>) {
        if self.fault.is_some() || segment.data.is_empty() {
            return;
        }
        let fault = match format.placement(segment) {
            Some(range) if segment.field == self.field => match range.start.cmp(&self.data.len()) {
                core::cmp::Ordering::Equal => {
                    self.data.extend_from_slice(segment.data);
                    return;
                }
                core::cmp::Ordering::Greater => MISSING_WHAT,
                core::cmp::Ordering::Less => MISPLACED_WHAT,
            },
            _ => MISPLACED_WHAT,
        };
        self.fault = Some(fault);
        self.data = Vec::new();
    }
}

/// Read packets in arrival order back into pictures of `format`.
///
/// Rows only increase within a picture and offsets only increase within a
/// row (§6.1.4, §6.1.5), so each segment must start where the previous one
/// ended: one that starts earlier (a duplicate or an overlap) or outside the
/// geometry is misplaced, and one that starts later leaves rows or pixels
/// missing. A picture is complete at its marker packet (§6.1.2) when its
/// segments filled it exactly; F is 0 for progressive video (§6.1.4).
///
/// Any other picture is dropped and reported as [`Damage`], once: a
/// sequence-number gap inside it, a payload that does not parse, a misplaced
/// or missing segment, a marker before it is full, and a timestamp or F
/// change before its marker. A gap at a picture boundary is charged to the
/// picture that lost its marker; the next one stands or falls on its own
/// segments. The Extended Sequence Number is not used to detect loss: a
/// sender that leaves it at zero (as `ffmpeg` does) is still read. A picture
/// is held as it arrives, so memory follows the octets received.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet;
/// [`Error::LimitExceeded`] when the format's picture is larger than
/// `limits.max_picture_octets`, before anything is read.
pub fn depacketise(
    format: &VideoFormat,
    limits: &DepacketiseLimits,
    packets: &[Vec<u8>],
) -> Result<Reassembly<Picture>> {
    let largest = format
        .picture_octets(false)
        .max(format.picture_octets(true));
    check_limit(
        largest as u64,
        limits.max_picture_octets as u64,
        "ST 2110-20 picture octets",
    )?;
    let mut units = Vec::new();
    let mut damage: Vec<Damage> = Vec::new();
    let mut current: Option<Building> = None;
    let mut last_seq: Option<SeqNo> = None;
    let mut close = |building: Building, index: usize, units: &mut Vec<Picture>| {
        let fault = building.fault.or_else(|| {
            (building.data.len() != format.picture_octets(building.field)).then_some(SHORT_WHAT)
        });
        match fault {
            Some(what) => damage.push(unit_dropped(what, index)),
            None => units.push(Picture {
                timestamp: building.timestamp,
                field: building.field,
                data: building.data,
            }),
        }
    };
    for (index, packet) in packets.iter().enumerate() {
        let header = RtpPacket::parse(packet)?;
        let gap = last_seq.is_some_and(|p| p.wrapping_next() != header.sequence_number);
        last_seq = Some(header.sequence_number);
        let payload = VideoPayload::parse(header.payload);
        let field = payload
            .as_ref()
            .ok()
            .and_then(|p| p.segments.first())
            .map_or_else(|| current.as_ref().is_some_and(|c| c.field), |s| s.field);
        let continues = current
            .as_ref()
            .is_some_and(|c| c.timestamp == header.timestamp && c.field == field);
        if !continues && let Some(mut previous) = current.take() {
            previous.fault.get_or_insert(UNMARKED_WHAT);
            close(previous, index, &mut units);
        }
        let building = current.get_or_insert_with(|| Building {
            timestamp: header.timestamp,
            field,
            data: Vec::new(),
            fault: None,
        });
        if gap && continues {
            building.fault.get_or_insert(LOST_WHAT);
        }
        match payload {
            Err(_) => {
                building.fault.get_or_insert(MALFORMED_WHAT);
            }
            Ok(payload) => {
                for segment in &payload.segments {
                    building.place(format, segment);
                }
            }
        }
        if header.marker
            && let Some(done) = current.take()
        {
            close(done, index, &mut units);
        }
    }
    if let Some(mut open) = current.take() {
        open.fault.get_or_insert(UNMARKED_WHAT);
        close(open, packets.len().saturating_sub(1), &mut units);
    }
    Ok(Reassembly { units, damage })
}

#[cfg(test)]
mod tests;
