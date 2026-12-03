//! The scaled and multiview sub-stream information boxes — ISO/IEC
//! 14496-15:2010 Annexes F and G.
//!
//! These boxes describe the tiers of a scalable (SVC), multiview (MVC), MVC
//! depth (MVCD) or auxiliary 3D (A3D) stream: what each tier depends on, its
//! initial parameter sets, its priority range, its rectangular region, its
//! bit rates and buffering model, and the groups of views a track carries.
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2010.md`
//! (F.7, F.8, Annex G), cross-checked against the MPEG FileFormatConformance machine-readable
//! syntax in `third_party/mpeg-ff-conformance/data/standard_features/14496-15/`
//! (`MPEGGroup/FileFormatConformance`, Clear BSD). Where the two disagree
//! the field is carried as read rather than interpreted, and the transcription
//! decides.
//!
//! Every reserved field is carried as read, and a group entry type this
//! module does not model keeps its bytes, so a rewritten box is byte-identical.

use alloc::vec::Vec;
use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::{fit_mask, need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
};
use crate::error::{Error, Result};

/// `ldep`.
pub const LDEP: [u8; BOX_TYPE_SIZE] = *b"ldep";
/// `buff`.
pub const BUFF: [u8; BOX_TYPE_SIZE] = *b"buff";
/// `svdr`.
pub const SVDR: [u8; BOX_TYPE_SIZE] = *b"svdr";
/// `svip`.
pub const SVIP: [u8; BOX_TYPE_SIZE] = *b"svip";
/// `svpr`.
pub const SVPR: [u8; BOX_TYPE_SIZE] = *b"svpr";
/// `rrgn`.
pub const RRGN: [u8; BOX_TYPE_SIZE] = *b"rrgn";
/// `tiri`.
pub const TIRI: [u8; BOX_TYPE_SIZE] = *b"tiri";
/// `tibr`.
pub const TIBR: [u8; BOX_TYPE_SIZE] = *b"tibr";
/// `mvcg`.
pub const MVCG: [u8; BOX_TYPE_SIZE] = *b"mvcg";
/// `mvra`.
pub const MVRA: [u8; BOX_TYPE_SIZE] = *b"mvra";

const U16_LEN: usize = core::mem::size_of::<u16>();
/// Bits in a byte.
const BITS_PER_BYTE: u32 = u8::BITS;
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Two `u32` fields, the stride of an attribute pair.
const U32_PAIR_LEN: usize = U32_LEN * 2;
/// Three `u32` fields.
const U32_TRIPLE_LEN: usize = U32_LEN * 3;
/// Two `u16` fields.
const U16_PAIR_LEN: usize = U16_LEN * 2;
/// Three `u16` fields.
const U16_TRIPLE_LEN: usize = U16_LEN * 3;
/// Two single-byte fields.
const U8_PAIR_LEN: usize = U8_LEN * 2;

/// The five `u32` fields of one `buff` operating point entry.
const BUFF_ENTRY_LEN: usize = U32_LEN * 5;
/// `tiri`'s fixed field run: `tierID` … `visualHeight`.
const TIRI_HEAD_LEN: usize = U16_LEN + U8_LEN + U8_LEN + U8_LEN + U8_LEN + U16_LEN + U16_LEN;
/// `tiri`'s flags and frame rate byte run.
const TIRI_FLAGS_LEN: usize = 1 + U16_LEN;
/// `tibr`'s six rates.
const TIBR_LEN: usize = U32_LEN * 6;
/// `svdr`/`svpr` bytes: 16 bits of first-byte fields and 16 of second-byte
/// fields.
const NARROW_BODY_LEN: usize = 4;
/// `svdr` field widths: `min_dependency_id(3)`, `min_temporal_id(3)`,
/// reserved(6), `min_quality_id(4)`, `max_dependency_id(3)`,
/// `max_temporal_id(3)`, reserved(6), `max_quality_id(4)`.
const SVDR_MIN_DEPENDENCY_BITS: u8 = 3;
const SVDR_MIN_TEMPORAL_BITS: u8 = 3;
const SVDR_RESERVED_BITS: u8 = 6;
const SVDR_MIN_QUALITY_BITS: u8 = 4;
const SVDR_MAX_DEPENDENCY_BITS: u8 = 3;
const SVDR_MAX_TEMPORAL_BITS: u8 = 3;
const SVDR_MAX_QUALITY_BITS: u8 = 4;
/// `svpr` field widths: reserved(2), `min_priorityId(6)`, reserved(2),
/// `max_priorityId(6)`.
const SVPR_RESERVED_BITS: u8 = 2;
const SVPR_PRIORITY_BITS: u8 = 6;
/// `svpr` is two 8-bit fields (G.3.5), half the width of `svdr`.
const SVPR_BODY_LEN: usize =
    2 * (SVPR_RESERVED_BITS + SVPR_PRIORITY_BITS) as usize / u8::BITS as usize;
/// The 6-bit reserved field `svdr` carries twice.
const RESERVED_6_MAX: u64 = (1 << SVDR_RESERVED_BITS) - 1;
/// The 2-bit reserved field `svpr` carries twice.
const RESERVED_2_MAX: u64 = (1 << SVPR_RESERVED_BITS) - 1;
/// The three id fields of `svdr`.
const DEPENDENCY_ID_MAX: u64 = (1 << SVDR_MIN_DEPENDENCY_BITS) - 1;
const QUALITY_ID_MAX: u64 = (1 << SVDR_MIN_QUALITY_BITS) - 1;
/// The `priority_id` field of `svpr`.
const PRIORITY_ID_MAX: u64 = (1 << SVPR_PRIORITY_BITS) - 1;
/// The bit set in the top bit of a byte: `rrgn`'s `dynamic_rect`.
const TOP_BIT: u8 = 1 << (u8::BITS - 1);
/// `tiri`: the two fields packed above `reserved(4)` in its flags byte.
const DISCARDABLE_SHIFT: u32 = u8::BITS - 2;
const CONSTANT_FRAME_RATE_SHIFT: u32 = u8::BITS - 4;
const DISCARDABLE_MAX: u8 = 0x03;
const RESERVED_FRAME_BITS_MAX: u8 = 0x0F;
/// `mvcg`: the 10-bit view id at the end of a `u16` field, after 6 reserved
/// bits.
const VIEW_ID_BITS: u32 = 10;
const VIEW_RESERVED_BITS: u32 = u16::BITS - VIEW_ID_BITS;
const VIEW_ID_MAX: u16 = (1 << VIEW_ID_BITS) - 1;
/// `rrgn`: the region fields are four `u16`.
const RRGN_RECT_LEN: usize = U16_LEN * 4;
const U8_LEN: usize = 1;

fn invalid_input<E>(what: &'static str) -> impl FnOnce(E) -> Error {
    move |_| Error::InvalidInput(what)
}

/// Parse a box's body after checking its type.
pub(crate) fn body_of<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<&'a [u8]> {
    let item = parse_box(bytes)?.0;
    if !item.four_cc().eq(fourcc) {
        return Err(Error::InvalidInput(what));
    }
    Ok(item.body)
}

/// Write a box header and then the body through `body`.
pub(crate) fn emit(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    body_len: usize,
    body: impl FnOnce(&mut [u8]) -> Result<usize>,
) -> Result<usize> {
    let need = box_len(BOX_HEADER_MIN_SIZE + body_len);
    need_out(buf, need, "box")?;
    let start = write_box_header(buf, fourcc, need)?;
    let written = body(&mut buf[start..])?;
    Ok(start + written)
}

macro_rules! parse_serialize {
    ($ty:ty, $fourcc:expr) => {
        impl<'a> Parse<'a> for $ty {
            type Error = Error;
            fn parse(bytes: &'a [u8]) -> Result<Self> {
                let body = body_of(bytes, &$fourcc, "box type")?;
                let mut value = Self::parse_body(body)?;
                let used = value.body_len();
                if used < body.len() {
                    value.keep_extra(&body[used..]);
                }
                Ok(value)
            }
        }

        impl Serialize for $ty {
            type Error = Error;
            fn serialized_len(&self) -> usize {
                box_len(BOX_HEADER_MIN_SIZE + self.body_len() + self.extra_bytes().len())
            }
            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let extra = self.extra_bytes();
                emit(buf, &$fourcc, self.body_len() + extra.len(), |out| {
                    let written = self.serialize_body(out)?;
                    out[written..written + extra.len()].copy_from_slice(extra);
                    Ok(written + extra.len())
                })
            }
        }
    };
}

// ---------------------------------------------------------------------------
// TierDependencyBox — ldep (F.8.5)
// ---------------------------------------------------------------------------

/// `ldep`: the tiers' dependency list (F.8.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TierDependencyBox {
    entries: Vec<u16>,
    trailing: Vec<u8>,
}

impl TierDependencyBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its entry list.
    #[must_use]
    pub fn new(entries: Vec<u16>) -> Self {
        Self {
            entries,
            trailing: Vec::new(),
        }
    }

    /// The dependency tier ids, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[u16] {
        &self.entries
    }

    fn body_len(&self) -> usize {
        U16_LEN + self.entries.len() * U16_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U16_LEN, "ldep entry_count").map_err(invalid_input("ldep entry_count"))?;
        let count = usize::from(Reader::new(body).u16("ldep entry_count")?);
        need_in(body, U16_LEN + count * U16_LEN, "ldep entries")
            .map_err(invalid_input("ldep entries"))?;
        let mut reader = Reader::at(body, U16_LEN);
        let entries = (0..count)
            .map(|_| reader.u16("ldep entry"))
            .collect::<core::result::Result<_, _>>()?;
        Ok(Self {
            entries,
            trailing: Vec::new(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let count = broadcast_core::len::fit_u16(self.entries.len(), "ldep entry_count")?;
        Writer::new(out).u16(count, "NAL substream count")?;
        let mut cursor = U16_LEN;
        for entry in &self.entries {
            Writer::at(out, cursor).u16(*entry, "NAL substream entry")?;
            cursor += U16_LEN;
        }
        Ok(cursor)
    }
}

parse_serialize!(TierDependencyBox, LDEP);

// ---------------------------------------------------------------------------
// BufferingBox — buff (F.8.9)
// ---------------------------------------------------------------------------

/// `buff`: the buffering model per operating point (F.8.9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BufferingBox {
    entries: Vec<BufferingEntry>,
    trailing: Vec<u8>,
}

/// One operating point of a [`BufferingBox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct BufferingEntry {
    /// `byte_rate`.
    pub byte_rate: u32,
    /// `cpb_size`.
    pub cpb_size: u32,
    /// `dpb_size`.
    pub dpb_size: u32,
    /// `init_cpb_delay`.
    pub init_cpb_delay: u32,
    /// `init_dpb_delay`.
    pub init_dpb_delay: u32,
}

impl BufferingEntry {
    /// Build one operating point entry.
    #[must_use]
    pub const fn new(
        byte_rate: u32,
        cpb_size: u32,
        dpb_size: u32,
        init_cpb_delay: u32,
        init_dpb_delay: u32,
    ) -> Self {
        Self {
            byte_rate,
            cpb_size,
            dpb_size,
            init_cpb_delay,
            init_dpb_delay,
        }
    }
}

impl BufferingBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its entries.
    #[must_use]
    pub fn new(entries: Vec<BufferingEntry>) -> Self {
        Self {
            entries,
            trailing: Vec::new(),
        }
    }

    /// The operating point entries, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[BufferingEntry] {
        &self.entries
    }

    fn body_len(&self) -> usize {
        U16_LEN + self.entries.len() * BUFF_ENTRY_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U16_LEN, "buff operating_point_count")
            .map_err(invalid_input("buff operating_point_count"))?;
        let count = usize::from(Reader::at(body, 0).u16("u16 field")?);
        need_in(
            body,
            U16_LEN + count * BUFF_ENTRY_LEN,
            "buff operating points",
        )
        .map_err(invalid_input("buff operating points"))?;
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let at = U16_LEN + i * BUFF_ENTRY_LEN;
            entries.push(BufferingEntry {
                byte_rate: Reader::at(body, at).u32("buff byte_rate")?,
                cpb_size: Reader::at(body, at + U32_LEN).u32("buff cpb_size")?,
                dpb_size: Reader::at(body, at + U32_PAIR_LEN).u32("buff dpb_size")?,
                init_cpb_delay: Reader::at(body, at + U32_TRIPLE_LEN).u32("buff init_cpb_delay")?,
                init_dpb_delay: Reader::at(body, at + U32_TRIPLE_LEN + U32_LEN)
                    .u32("buff init_dpb_delay")?,
            });
        }
        Ok(Self {
            entries,
            trailing: Vec::new(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let count = broadcast_core::len::fit_u16(self.entries.len(), "buff operating_point_count")?;
        Writer::new(out).u16(count, "NAL substream count")?;
        let mut cursor = U16_LEN;
        for entry in &self.entries {
            for value in [
                entry.byte_rate,
                entry.cpb_size,
                entry.dpb_size,
                entry.init_cpb_delay,
                entry.init_dpb_delay,
            ] {
                Writer::at(out, cursor).u32(value, "NAL substream value")?;
                cursor += U32_LEN;
            }
        }
        Ok(cursor)
    }
}

parse_serialize!(BufferingBox, BUFF);

// ---------------------------------------------------------------------------
// SvcDependencyRangeBox — svdr (G.3.3)
// ---------------------------------------------------------------------------

/// `svdr`: the dependency, temporal and quality id range of a tier (G.3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SvcDependencyRangeBox {
    min_dependency_id: u8,
    min_temporal_id: u8,
    min_quality_id: u8,
    max_dependency_id: u8,
    max_temporal_id: u8,
    max_quality_id: u8,
    reserved: [u8; U8_PAIR_LEN],
    trailing: Vec<u8>,
}

impl SvcDependencyRangeBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from the six ids.
    #[must_use]
    pub const fn new(min: (u8, u8, u8), max: (u8, u8, u8)) -> Self {
        Self {
            trailing: Vec::new(),
            min_dependency_id: min.0,
            min_temporal_id: min.1,
            min_quality_id: min.2,
            max_dependency_id: max.0,
            max_temporal_id: max.1,
            max_quality_id: max.2,
            reserved: [0; 2],
        }
    }

    /// The minimum ids, as `(dependency, temporal, quality)`.
    #[must_use]
    pub const fn minimum(&self) -> (u8, u8, u8) {
        (
            self.min_dependency_id,
            self.min_temporal_id,
            self.min_quality_id,
        )
    }

    /// The maximum ids, as `(dependency, temporal, quality)`.
    #[must_use]
    pub const fn maximum(&self) -> (u8, u8, u8) {
        (
            self.max_dependency_id,
            self.max_temporal_id,
            self.max_quality_id,
        )
    }

    /// The two 6-bit reserved fields, as read.
    #[must_use]
    pub const fn reserved(&self) -> [u8; 2] {
        self.reserved
    }

    fn body_len(&self) -> usize {
        NARROW_BODY_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, NARROW_BODY_LEN, "svdr").map_err(invalid_input("svdr"))?;
        let mut reader = BitReader::new(&body[..NARROW_BODY_LEN]);
        let mut bits = |n: u32, what: &'static str| -> Result<u64> {
            reader
                .read_bits(n, what)
                .map_err(|_| Error::InvalidInput(what))
        };
        let min_dependency_id = narrow(
            bits(
                u32::from(SVDR_MIN_DEPENDENCY_BITS),
                "svdr min_dependency_id",
            )?,
            DEPENDENCY_ID_MAX,
        )?;
        let min_temporal_id = narrow(
            bits(u32::from(SVDR_MIN_TEMPORAL_BITS), "svdr min_temporal_id")?,
            DEPENDENCY_ID_MAX,
        )?;
        let first_reserved = narrow(
            bits(u32::from(SVDR_RESERVED_BITS), "svdr reserved")?,
            RESERVED_6_MAX,
        )?;
        let min_quality_id = narrow(
            bits(u32::from(SVDR_MIN_QUALITY_BITS), "svdr min_quality_id")?,
            QUALITY_ID_MAX,
        )?;
        let max_dependency_id = narrow(
            bits(
                u32::from(SVDR_MAX_DEPENDENCY_BITS),
                "svdr max_dependency_id",
            )?,
            DEPENDENCY_ID_MAX,
        )?;
        let max_temporal_id = narrow(
            bits(u32::from(SVDR_MAX_TEMPORAL_BITS), "svdr max_temporal_id")?,
            DEPENDENCY_ID_MAX,
        )?;
        let second_reserved = narrow(
            bits(u32::from(SVDR_RESERVED_BITS), "svdr reserved")?,
            RESERVED_6_MAX,
        )?;
        let max_quality_id = narrow(
            bits(u32::from(SVDR_MAX_QUALITY_BITS), "svdr max_quality_id")?,
            QUALITY_ID_MAX,
        )?;
        Ok(Self {
            trailing: Vec::new(),
            min_dependency_id,
            min_temporal_id,
            min_quality_id,
            max_dependency_id,
            max_temporal_id,
            reserved: [first_reserved, second_reserved],
            max_quality_id,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, NARROW_BODY_LEN, "SvcDependencyRangeBox")?;
        let mut bytes = [0u8; NARROW_BODY_LEN];
        let mut writer = BitWriter::new(&mut bytes);
        for (value, n) in [
            (self.min_dependency_id, SVDR_MIN_DEPENDENCY_BITS),
            (self.min_temporal_id, SVDR_MIN_TEMPORAL_BITS),
            (self.reserved[0], SVDR_RESERVED_BITS),
            (self.min_quality_id, SVDR_MIN_QUALITY_BITS),
            (self.max_dependency_id, SVDR_MAX_DEPENDENCY_BITS),
            (self.max_temporal_id, SVDR_MAX_TEMPORAL_BITS),
            (self.reserved[1], SVDR_RESERVED_BITS),
            (self.max_quality_id, SVDR_MAX_QUALITY_BITS),
        ] {
            writer
                .write_bits(u64::from(value), u32::from(n), "svdr field")
                .map_err(|_| Error::InvalidInput("svdr field"))?;
        }
        out[..NARROW_BODY_LEN].copy_from_slice(&bytes);
        Ok(NARROW_BODY_LEN)
    }
}

parse_serialize!(SvcDependencyRangeBox, SVDR);

// ---------------------------------------------------------------------------
// InitialParameterSetBox — svip (G.3.4)
// ---------------------------------------------------------------------------

/// `svip`: the SPS and PPS indices a tier starts from (G.3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct InitialParameterSetBox {
    sps_indices: Vec<u8>,
    pps_indices: Vec<u8>,
    trailing: Vec<u8>,
}

impl InitialParameterSetBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its index lists.
    #[must_use]
    pub fn new(sps_indices: Vec<u8>, pps_indices: Vec<u8>) -> Self {
        Self {
            trailing: Vec::new(),
            sps_indices,
            pps_indices,
        }
    }

    /// The SPS indices, in wire order.
    #[must_use]
    pub fn sps_indices(&self) -> &[u8] {
        &self.sps_indices
    }

    /// The PPS indices, in wire order.
    #[must_use]
    pub fn pps_indices(&self) -> &[u8] {
        &self.pps_indices
    }

    fn body_len(&self) -> usize {
        U8_PAIR_LEN + self.sps_indices.len() + self.pps_indices.len()
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, 1, "svip sps_id_count").map_err(invalid_input("svip sps_id_count"))?;
        let sps_count = usize::from(body[0]);
        need_in(body, 1 + sps_count, "svip SPS indices")
            .map_err(invalid_input("svip SPS indices"))?;
        let sps_indices = body[1..1 + sps_count].to_vec();
        let at = 1 + sps_count;
        need_in(body, at + 1, "svip pps_id_count").map_err(invalid_input("svip pps_id_count"))?;
        let pps_count = usize::from(body[at]);
        need_in(body, at + 1 + pps_count, "svip PPS indices")
            .map_err(invalid_input("svip PPS indices"))?;
        Ok(Self {
            trailing: Vec::new(),
            sps_indices,
            pps_indices: body[at + 1..at + 1 + pps_count].to_vec(),
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let sps = broadcast_core::len::fit_u8(self.sps_indices.len(), "svip sps_id_count")?;
        let pps = broadcast_core::len::fit_u8(self.pps_indices.len(), "svip pps_id_count")?;
        let mut cursor = 0usize;
        out[cursor] = sps;
        cursor += 1;
        out[cursor..cursor + self.sps_indices.len()].copy_from_slice(&self.sps_indices);
        cursor += self.sps_indices.len();
        out[cursor] = pps;
        cursor += 1;
        out[cursor..cursor + self.pps_indices.len()].copy_from_slice(&self.pps_indices);
        Ok(cursor + self.pps_indices.len())
    }
}

parse_serialize!(InitialParameterSetBox, SVIP);

// ---------------------------------------------------------------------------
// PriorityRangeBox — svpr (G.3.5)
// ---------------------------------------------------------------------------

/// `svpr`: the `priority_id` range of a view (G.3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PriorityRangeBox {
    min_priority_id: u8,
    max_priority_id: u8,
    reserved: [u8; U8_PAIR_LEN],
    trailing: Vec<u8>,
}

impl PriorityRangeBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from the minimum and maximum priority.
    #[must_use]
    pub const fn new(min_priority_id: u8, max_priority_id: u8) -> Self {
        Self {
            trailing: Vec::new(),
            min_priority_id,
            max_priority_id,
            reserved: [0; 2],
        }
    }

    /// The minimum `priority_id`.
    #[must_use]
    pub const fn min_priority_id(&self) -> u8 {
        self.min_priority_id
    }

    /// The maximum `priority_id`.
    #[must_use]
    pub const fn max_priority_id(&self) -> u8 {
        self.max_priority_id
    }

    /// The two 2-bit reserved fields, as read.
    #[must_use]
    pub const fn reserved(&self) -> [u8; 2] {
        self.reserved
    }

    fn body_len(&self) -> usize {
        SVPR_BODY_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, SVPR_BODY_LEN, "svpr").map_err(invalid_input("svpr"))?;
        let mut reader = BitReader::new(&body[..SVPR_BODY_LEN]);
        let mut bits = |n: u32, what: &'static str| -> Result<u64> {
            reader
                .read_bits(n, what)
                .map_err(|_| Error::InvalidInput(what))
        };
        let first_reserved = narrow(
            bits(u32::from(SVPR_RESERVED_BITS), "svpr reserved")?,
            RESERVED_2_MAX,
        )?;
        let min_priority_id = narrow(
            bits(u32::from(SVPR_PRIORITY_BITS), "svpr min_priorityId")?,
            PRIORITY_ID_MAX,
        )?;
        let second_reserved = narrow(
            bits(u32::from(SVPR_RESERVED_BITS), "svpr reserved")?,
            RESERVED_2_MAX,
        )?;
        let max_priority_id = narrow(
            bits(u32::from(SVPR_PRIORITY_BITS), "svpr max_priorityId")?,
            PRIORITY_ID_MAX,
        )?;
        Ok(Self {
            trailing: Vec::new(),
            min_priority_id,
            max_priority_id,
            reserved: [first_reserved, second_reserved],
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, SVPR_BODY_LEN, "PriorityRangeBox")?;
        let mut bytes = [0u8; SVPR_BODY_LEN];
        let mut writer = BitWriter::new(&mut bytes);
        for (value, n) in [
            (self.reserved[0], SVPR_RESERVED_BITS),
            (self.min_priority_id, SVPR_PRIORITY_BITS),
            (self.reserved[1], SVPR_RESERVED_BITS),
            (self.max_priority_id, SVPR_PRIORITY_BITS),
        ] {
            writer
                .write_bits(u64::from(value), u32::from(n), "svpr field")
                .map_err(|_| Error::InvalidInput("svpr field"))?;
        }
        out[..SVPR_BODY_LEN].copy_from_slice(&bytes);
        Ok(SVPR_BODY_LEN)
    }
}

parse_serialize!(PriorityRangeBox, SVPR);

// ---------------------------------------------------------------------------
// RectRegionBox — rrgn (G.3.6)
// ---------------------------------------------------------------------------

/// `rrgn`: the rectangular region a tier is decoded for (G.3.6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RectRegionBox {
    base_region_tier_id: u16,
    dynamic_rect: bool,
    reserved: u8,
    region: Option<RectRegionCoordinates>,
    trailing: Vec<u8>,
}

/// The static rectangle a [`RectRegionBox`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RectRegionCoordinates {
    /// `horizontal_offset`.
    pub horizontal_offset: u16,
    /// `vertical_offset`.
    pub vertical_offset: u16,
    /// `region_width`.
    pub width: u16,
    /// `region_height`.
    pub height: u16,
}

impl RectRegionBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one for a static region.
    #[must_use]
    pub fn static_region(base_region_tier_id: u16, region: RectRegionCoordinates) -> Self {
        Self {
            trailing: Vec::new(),
            base_region_tier_id,
            dynamic_rect: false,
            reserved: 0,
            region: Some(region),
        }
    }

    /// Build one for a region the bitstream signals dynamically.
    #[must_use]
    pub fn dynamic(base_region_tier_id: u16) -> Self {
        Self {
            trailing: Vec::new(),
            base_region_tier_id,
            dynamic_rect: true,
            reserved: 0,
            region: None,
        }
    }

    /// The tier the region is relative to.
    #[must_use]
    pub const fn base_region_tier_id(&self) -> u16 {
        self.base_region_tier_id
    }

    /// Whether the region is signalled in the bitstream.
    #[must_use]
    pub const fn is_dynamic(&self) -> bool {
        self.dynamic_rect
    }

    /// The static region, when the box carries one.
    #[must_use]
    pub const fn region(&self) -> Option<RectRegionCoordinates> {
        self.region
    }

    /// The 7 reserved bits after `dynamic_rect`, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    fn body_len(&self) -> usize {
        U16_LEN + U8_LEN + self.region.map_or(0, |_| RRGN_RECT_LEN)
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U16_LEN + U8_LEN, "rrgn").map_err(invalid_input("rrgn"))?;
        let base_region_tier_id = Reader::at(body, 0).u16("rrgn base_region_tierID")?;
        let flags = body[U16_LEN];
        let dynamic_rect = flags & TOP_BIT != 0;
        let reserved = flags & !TOP_BIT;
        let region = if dynamic_rect {
            None
        } else {
            need_in(body, U16_LEN + U8_LEN + RRGN_RECT_LEN, "rrgn region")
                .map_err(invalid_input("rrgn region"))?;
            let at = U16_LEN + U8_LEN;
            Some(RectRegionCoordinates {
                horizontal_offset: Reader::at(body, at).u16("rrgn horizontal_offset")?,
                vertical_offset: Reader::at(body, at + U16_LEN).u16("rrgn vertical_offset")?,
                width: Reader::at(body, at + U16_PAIR_LEN).u16("rrgn region_width")?,
                height: Reader::at(body, at + U16_TRIPLE_LEN).u16("rrgn region_height")?,
            })
        };
        Ok(Self {
            trailing: Vec::new(),
            base_region_tier_id,
            dynamic_rect,
            reserved,
            region,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        Writer::new(out).u16(
            self.base_region_tier_id,
            "NAL substream base region tier id",
        )?;
        let mut cursor = U16_LEN;
        out[cursor] = self.reserved | (u8::from(self.dynamic_rect) * TOP_BIT);
        cursor += 1;
        if let Some(region) = self.region {
            Writer::at(out, cursor).u16(
                region.horizontal_offset,
                "NAL substream region horizontal offset",
            )?;
            cursor += U16_LEN;
            Writer::at(out, cursor).u16(
                region.vertical_offset,
                "NAL substream region vertical offset",
            )?;
            cursor += U16_LEN;
            Writer::at(out, cursor).u16(region.width, "NAL substream region width")?;
            cursor += U16_LEN;
            Writer::at(out, cursor).u16(region.height, "NAL substream region height")?;
            cursor += U16_LEN;
        }
        Ok(cursor)
    }
}

parse_serialize!(RectRegionBox, RRGN);

// ---------------------------------------------------------------------------
// TierInfoBox — tiri (F.8.10)
// ---------------------------------------------------------------------------

/// `tiri`: a tier's profile, level, size and frame rate (F.8.10).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TierInfoBox {
    tier_id: u16,
    profile_indication: u8,
    profile_compatibility: u8,
    level_indication: u8,
    reserved: u8,
    visual_width: u16,
    visual_height: u16,
    discardable: u8,
    constant_frame_rate: u8,
    reserved_frames: u8,
    frame_rate: u16,
    trailing: Vec<u8>,
}

impl TierInfoBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its fields; the reserved bits start zero.
    #[must_use]
    pub const fn new(
        tier_id: u16,
        profile_indication: u8,
        profile_compatibility: u8,
        level_indication: u8,
        visual_width: u16,
        visual_height: u16,
        discardable: u8,
        constant_frame_rate: u8,
        frame_rate: u16,
    ) -> Self {
        Self {
            trailing: Vec::new(),
            tier_id,
            profile_indication,
            profile_compatibility,
            level_indication,
            reserved: 0,
            visual_width,
            visual_height,
            discardable,
            constant_frame_rate,
            reserved_frames: 0,
            frame_rate,
        }
    }

    /// `tierID`.
    #[must_use]
    pub const fn tier_id(&self) -> u16 {
        self.tier_id
    }

    /// `profileIndication`.
    #[must_use]
    pub const fn profile_indication(&self) -> u8 {
        self.profile_indication
    }

    /// `profile_compatibility`.
    #[must_use]
    pub const fn profile_compatibility(&self) -> u8 {
        self.profile_compatibility
    }

    /// `levelIndication`.
    #[must_use]
    pub const fn level_indication(&self) -> u8 {
        self.level_indication
    }

    /// `visualWidth`.
    #[must_use]
    pub const fn visual_width(&self) -> u16 {
        self.visual_width
    }

    /// `visualHeight`.
    #[must_use]
    pub const fn visual_height(&self) -> u16 {
        self.visual_height
    }

    /// `discardable`.
    #[must_use]
    pub const fn discardable(&self) -> u8 {
        self.discardable
    }

    /// `constantFrameRate`.
    #[must_use]
    pub const fn constant_frame_rate(&self) -> u8 {
        self.constant_frame_rate
    }

    /// `frameRate`.
    #[must_use]
    pub const fn frame_rate(&self) -> u16 {
        self.frame_rate
    }

    /// The 8-bit reserved field before `visualWidth`, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The 4-bit reserved field before `frameRate`, as read.
    #[must_use]
    pub const fn reserved_frame_bits(&self) -> u8 {
        self.reserved_frames
    }

    fn body_len(&self) -> usize {
        TIRI_HEAD_LEN + TIRI_FLAGS_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, TIRI_HEAD_LEN + TIRI_FLAGS_LEN, "tiri").map_err(invalid_input("tiri"))?;
        let mut at = 0usize;
        let tier_id = Reader::at(body, at).u16("tiri tierID")?;
        at += U16_LEN;
        let profile_indication = body[at];
        at += U8_LEN;
        let profile_compatibility = body[at];
        at += U8_LEN;
        let level_indication = body[at];
        at += U8_LEN;
        let reserved = body[at];
        at += U8_LEN;
        let visual_width = Reader::at(body, at).u16("tiri visualWidth")?;
        at += U16_LEN;
        let visual_height = Reader::at(body, at).u16("tiri visualHeight")?;
        at += U16_LEN;
        let flags = body[at];
        at += U8_LEN;
        Ok(Self {
            trailing: Vec::new(),
            tier_id,
            profile_indication,
            profile_compatibility,
            level_indication,
            reserved,
            visual_width,
            visual_height,
            discardable: (flags >> DISCARDABLE_SHIFT) & DISCARDABLE_MAX,
            constant_frame_rate: (flags >> CONSTANT_FRAME_RATE_SHIFT) & DISCARDABLE_MAX,
            reserved_frames: flags & RESERVED_FRAME_BITS_MAX,
            frame_rate: Reader::at(body, at).u16("tiri frameRate")?,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        Writer::new(out).u16(self.tier_id, "NAL substream tier id")?;
        let mut cursor = U16_LEN;
        for value in [
            self.profile_indication,
            self.profile_compatibility,
            self.level_indication,
            self.reserved,
        ] {
            out[cursor] = value;
            cursor += U8_LEN;
        }
        Writer::at(out, cursor).u16(self.visual_width, "NAL substream visual width")?;
        cursor += U16_LEN;
        Writer::at(out, cursor).u16(self.visual_height, "NAL substream visual height")?;
        cursor += U16_LEN;
        out[cursor] = (fit_mask(self.discardable, DISCARDABLE_MAX, "discardable")?
            << DISCARDABLE_SHIFT)
            | (fit_mask(
                self.constant_frame_rate,
                DISCARDABLE_MAX,
                "constantFrameRate",
            )? << CONSTANT_FRAME_RATE_SHIFT)
            | fit_mask(self.reserved_frames, RESERVED_FRAME_BITS_MAX, "reserved")?;
        cursor += U8_LEN;
        Writer::at(out, cursor).u16(self.frame_rate, "NAL substream frame rate")?;
        cursor += U16_LEN;
        Ok(cursor)
    }
}

parse_serialize!(TierInfoBox, TIRI);

// ---------------------------------------------------------------------------
// TierBitRateBox — tibr (F.8.11)
// ---------------------------------------------------------------------------

/// `tibr`: the whole-stream and per-tier bit rates (F.8.11).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TierBitRateBox {
    base_bit_rate: u32,
    max_bit_rate: u32,
    avg_bit_rate: u32,
    tier_base_bit_rate: u32,
    tier_max_bit_rate: u32,
    tier_avg_bit_rate: u32,
    trailing: Vec<u8>,
}

impl TierBitRateBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its six rates.
    #[must_use]
    pub const fn new(rates: [u32; 6]) -> Self {
        Self {
            trailing: Vec::new(),
            base_bit_rate: rates[0],
            max_bit_rate: rates[1],
            avg_bit_rate: rates[2],
            tier_base_bit_rate: rates[3],
            tier_max_bit_rate: rates[4],
            tier_avg_bit_rate: rates[5],
        }
    }

    /// `baseBitRate`.
    #[must_use]
    pub const fn base_bit_rate(&self) -> u32 {
        self.base_bit_rate
    }

    /// `maxBitRate`.
    #[must_use]
    pub const fn max_bit_rate(&self) -> u32 {
        self.max_bit_rate
    }

    /// `avgBitRate`.
    #[must_use]
    pub const fn avg_bit_rate(&self) -> u32 {
        self.avg_bit_rate
    }

    /// `tierBaseBitRate`.
    #[must_use]
    pub const fn tier_base_bit_rate(&self) -> u32 {
        self.tier_base_bit_rate
    }

    /// `tierMaxBitRate`.
    #[must_use]
    pub const fn tier_max_bit_rate(&self) -> u32 {
        self.tier_max_bit_rate
    }

    /// `tierAvgBitRate`.
    #[must_use]
    pub const fn tier_avg_bit_rate(&self) -> u32 {
        self.tier_avg_bit_rate
    }

    fn body_len(&self) -> usize {
        TIBR_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, TIBR_LEN, "tibr").map_err(invalid_input("tibr"))?;
        Ok(Self {
            trailing: Vec::new(),
            base_bit_rate: Reader::at(body, 0).u32("tibr baseBitRate")?,
            max_bit_rate: Reader::at(body, U32_LEN).u32("tibr maxBitRate")?,
            avg_bit_rate: Reader::at(body, U32_PAIR_LEN).u32("tibr avgBitRate")?,
            tier_base_bit_rate: Reader::at(body, U32_TRIPLE_LEN).u32("tibr tierBaseBitRate")?,
            tier_max_bit_rate: Reader::at(body, U32_TRIPLE_LEN + U32_LEN)
                .u32("tibr tierMaxBitRate")?,
            tier_avg_bit_rate: Reader::at(body, TIBR_LEN - U32_LEN).u32("tibr tierAvgBitRate")?,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        let rates = [
            self.base_bit_rate,
            self.max_bit_rate,
            self.avg_bit_rate,
            self.tier_base_bit_rate,
            self.tier_max_bit_rate,
            self.tier_avg_bit_rate,
        ];
        let mut writer = Writer::new(out);
        for rate in rates {
            writer.u32(rate, "NAL substream rate")?;
        }
        Ok(writer.position())
    }
}

parse_serialize!(TierBitRateBox, TIBR);

// ---------------------------------------------------------------------------
// MultiviewGroupBox — mvcg (F.8.8)
// ---------------------------------------------------------------------------

/// `mvcg`: the tracks and views one multiview group carries (F.8.8).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MultiviewGroupBox {
    version: u8,
    flags: u32,
    multiview_group_id: u32,
    reserved: u8,
    entries: Vec<MultiviewGroupEntry>,
    children: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

/// One entry of a [`MultiviewGroupBox`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MultiviewGroupEntry {
    /// `entry_type == 0`: a whole track.
    Track {
        /// `track_id`.
        track_id: u32,
    },
    /// `entry_type == 1`: one tier of a track.
    TrackTier {
        /// `track_id`.
        track_id: u32,
        /// `tier_id`.
        tier_id: u16,
    },
    /// `entry_type == 2`: an output view.
    OutputView {
        /// `output_view_id`.
        output_view_id: u16,
        /// The 6 reserved bits, as read.
        reserved: u8,
    },
    /// `entry_type == 3`: a range of views.
    ViewRange {
        /// `start_view_id`.
        start_view_id: u16,
        /// `view_count`.
        view_count: u16,
        /// The 6 reserved bits, as read.
        reserved: u8,
    },
    /// An entry type this box does not model, kept whole.
    Other {
        /// `entry_type`.
        entry_type: u8,
        /// Every byte after the type byte.
        data: Vec<u8>,
    },
}

impl MultiviewGroupBox {
    fn extra_bytes(&self) -> &[u8] {
        &[]
    }

    fn keep_extra(&mut self, _bytes: &[u8]) {}

    /// Build one with no entries or children.
    #[must_use]
    pub fn new(multiview_group_id: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            multiview_group_id,
            reserved: 0,
            entries: Vec::new(),
            children: Vec::new(),
            trailing: Vec::new(),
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

    /// `multiview_group_id`.
    #[must_use]
    pub const fn multiview_group_id(&self) -> u32 {
        self.multiview_group_id
    }

    /// The single-byte reserved field after the entry count, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The entries, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[MultiviewGroupEntry] {
        &self.entries
    }

    /// The optional child boxes, verbatim in wire order.
    #[must_use]
    pub fn children(&self) -> &[OpaqueBox] {
        &self.children
    }

    /// The bytes after the last complete child box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn body_len(&self) -> usize {
        let entries: usize = self
            .entries
            .iter()
            .map(|entry| 1 + entry.payload_len())
            .sum();
        FULLBOX_EXTRA_SIZE
            + U32_LEN
            + U16_LEN
            + U8_LEN
            + entries
            + self
                .children
                .iter()
                .map(OpaqueBox::serialized_len)
                .sum::<usize>()
            + self.trailing.len()
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + U32_LEN + U16_LEN + U8_LEN,
            "mvcg",
        )
        .map_err(invalid_input("mvcg"))?;
        let version = body[0];
        let flags = Reader::at(body, 1).u24("u24 field")?;
        let mut at = FULLBOX_EXTRA_SIZE;
        let multiview_group_id = Reader::at(body, at).u32("mvcg multiview_group_id")?;
        at += U32_LEN;
        let count = usize::from(Reader::at(body, at).u16("mvcg num_entries")?);
        at += U16_LEN;
        let reserved = body[at];
        at += U8_LEN;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let entry_type = *body.get(at).ok_or(Error::InvalidInput("mvcg entry_type"))?;
            at += 1;
            let (entry, used) = MultiviewGroupEntry::parse(entry_type, &body[at..])?;
            at += used;
            entries.push(entry);
        }
        let (children, trailing) = crate::box_support::capture_children(&body[at..]).into_parts();
        Ok(Self {
            version,
            flags,
            multiview_group_id,
            reserved,
            entries,
            children,
            trailing,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "MultiviewGroupBox")?;
        out[..FULLBOX_EXTRA_SIZE].copy_from_slice(&[0u8; FULLBOX_EXTRA_SIZE]);
        out[0] = self.version;
        out[1..FULLBOX_EXTRA_SIZE].copy_from_slice(&self.flags.to_be_bytes()[1..]);
        let mut cursor = FULLBOX_EXTRA_SIZE;
        Writer::at(out, cursor).u32(self.multiview_group_id, "NAL substream multiview group id")?;
        cursor += U32_LEN;
        let count = broadcast_core::len::fit_u16(self.entries.len(), "mvcg num_entries")?;
        Writer::at(out, cursor).u16(count, "NAL substream count")?;
        cursor += U16_LEN;
        out[cursor] = self.reserved;
        cursor += U8_LEN;
        for entry in &self.entries {
            out[cursor] = entry.tag();
            cursor += 1;
            cursor = entry.write_payload(out, cursor)?;
        }
        for (index, child) in self.children.iter().enumerate() {
            cursor +=
                child.serialize_child_into(&mut out[cursor..], index + 1 == self.children.len())?;
        }
        out[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

impl MultiviewGroupEntry {
    /// The spec token of the entry type, per the #204 label convention.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Track { .. } => "track",
            Self::TrackTier { .. } => "track-tier",
            Self::OutputView { .. } => "output-view",
            Self::ViewRange { .. } => "view-range",
            Self::Other { .. } => "other",
        }
    }

    fn payload_len(&self) -> usize {
        match self {
            Self::Track { .. } => U32_LEN,
            Self::TrackTier { .. } => U32_LEN + U16_LEN,
            Self::OutputView { .. } => U16_LEN,
            Self::ViewRange { .. } => U16_LEN * 2,
            Self::Other { data, .. } => data.len(),
        }
    }

    fn tag(&self) -> u8 {
        match self {
            Self::Track { .. } => 0,
            Self::TrackTier { .. } => 1,
            Self::OutputView { .. } => 2,
            Self::ViewRange { .. } => 3,
            Self::Other { entry_type, .. } => *entry_type,
        }
    }

    fn write_payload(&self, out: &mut [u8], at: usize) -> Result<usize> {
        let mut writer = Writer::at(out, at);
        match self {
            Self::Track { track_id } => writer.u32(*track_id, "NAL substream track id")?,
            Self::TrackTier { track_id, tier_id } => {
                writer.u32(*track_id, "NAL substream track id")?;
                writer.u16(*tier_id, "NAL substream tier id")?;
            }
            Self::OutputView {
                output_view_id,
                reserved,
            } => {
                writer.u16(
                    view_word(*reserved, *output_view_id)?,
                    "NAL substream value",
                )?;
            }
            Self::ViewRange {
                start_view_id,
                view_count,
                reserved,
            } => {
                writer.u16(view_word(*reserved, *start_view_id)?, "NAL substream head")?;
                writer.u16(*view_count, "NAL substream view count")?;
            }
            Self::Other { data, .. } => writer.bytes(data, "NAL substream data")?,
        }
        Ok(writer.position())
    }

    fn parse(entry_type: u8, body: &[u8]) -> Result<(Self, usize)> {
        Ok(match entry_type {
            0 => {
                need_in(body, U32_LEN, "mvcg track_id").map_err(invalid_input("mvcg track_id"))?;
                (
                    Self::Track {
                        track_id: Reader::at(body, 0).u32("mvcg track_id")?,
                    },
                    U32_LEN,
                )
            }
            1 => {
                need_in(body, U32_LEN + U16_LEN, "mvcg track tier")
                    .map_err(invalid_input("mvcg track tier"))?;
                (
                    Self::TrackTier {
                        track_id: Reader::at(body, 0).u32("mvcg track_id")?,
                        tier_id: Reader::at(body, U32_LEN).u16("mvcg tier_id")?,
                    },
                    U32_LEN + U16_LEN,
                )
            }
            2 => {
                need_in(body, U16_LEN, "mvcg output_view_id")
                    .map_err(invalid_input("mvcg output_view_id"))?;
                let value = Reader::at(body, 0).u16("mvcg output_view_id")?;
                (
                    Self::OutputView {
                        reserved: view_reserved(value),
                        output_view_id: value & VIEW_ID_MAX,
                    },
                    U16_LEN,
                )
            }
            3 => {
                need_in(body, U16_PAIR_LEN, "mvcg view range")
                    .map_err(invalid_input("mvcg view range"))?;
                let start = Reader::at(body, 0).u16("mvcg start_view_id")?;
                (
                    Self::ViewRange {
                        start_view_id: start & VIEW_ID_MAX,
                        view_count: Reader::at(body, U16_LEN).u16("mvcg view_count")?,
                        reserved: view_reserved(start),
                    },
                    U16_PAIR_LEN,
                )
            }
            // The syntax defines no length for an unmodelled entry type, so
            // the rest of the box is its payload: the walk stops here and the
            // entry keeps every byte, so nothing is dropped and the box
            // round-trips.
            other => (
                Self::Other {
                    entry_type: other,
                    data: body.to_vec(),
                },
                body.len(),
            ),
        })
    }
}

parse_serialize!(MultiviewGroupBox, MVCG);

// ---------------------------------------------------------------------------
// MultiviewRelationAttributeBox — mvra (F.8.12)
// ---------------------------------------------------------------------------

/// `mvra`: the attribute values every view of a set shares, and the one that
/// differentiates them (F.8.12).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MultiviewRelationAttributeBox {
    version: u8,
    flags: u32,
    common: Vec<(u32, u32)>,
    differentiating: Vec<u32>,
    trailing: Vec<u8>,
}

impl MultiviewRelationAttributeBox {
    /// The bytes after the fields the syntax defines, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn extra_bytes(&self) -> &[u8] {
        &self.trailing
    }

    fn keep_extra(&mut self, bytes: &[u8]) {
        self.trailing = bytes.to_vec();
    }

    /// Build one from its attribute lists.
    #[must_use]
    pub fn new(common: Vec<(u32, u32)>, differentiating: Vec<u32>) -> Self {
        Self {
            trailing: Vec::new(),
            version: 0,
            flags: 0,
            common,
            differentiating,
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

    /// The `(common_attribute, common_value)` pairs.
    #[must_use]
    pub fn common(&self) -> &[(u32, u32)] {
        &self.common
    }

    /// The `differentiating_attribute` values.
    #[must_use]
    pub fn differentiating(&self) -> &[u32] {
        &self.differentiating
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + U16_LEN
            + self.common.len() * U32_PAIR_LEN
            + U16_LEN
            + self.differentiating.len() * U32_LEN
    }

    /// Parse the payload after the box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE + U16_LEN, "mvra").map_err(invalid_input("mvra"))?;
        let version = body[0];
        let flags = Reader::at(body, 1).u24("u24 field")?;
        let mut at = FULLBOX_EXTRA_SIZE;
        let common_count = usize::from(Reader::at(body, at).u16("mvra num_common_attributes")?);
        at += U16_LEN;
        need_in(
            body,
            at + common_count * U32_PAIR_LEN + U16_LEN,
            "mvra common attributes",
        )
        .map_err(invalid_input("mvra common attributes"))?;
        let mut common = Vec::with_capacity(common_count);
        for _ in 0..common_count {
            common.push((
                Reader::at(body, at).u32("mvra common_attribute")?,
                Reader::at(body, at + U32_LEN).u32("mvra common_value")?,
            ));
            at += U32_PAIR_LEN;
        }
        let diff_count =
            usize::from(Reader::at(body, at).u16("mvra num_differentiating_attributes")?);
        at += U16_LEN;
        need_in(
            body,
            at + diff_count * U32_LEN,
            "mvra differentiating attributes",
        )
        .map_err(invalid_input("mvra differentiating attributes"))?;
        let differentiating = (0..diff_count)
            .map(|i| Reader::at(body, at + i * U32_LEN).u32("mvra differentiating_attribute"))
            .collect::<core::result::Result<Vec<u32>, _>>()?;
        Ok(Self {
            trailing: Vec::new(),
            version,
            flags,
            common,
            differentiating,
        })
    }

    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, self.body_len(), "MultiviewRelationAttributeBox")?;
        out[..FULLBOX_EXTRA_SIZE].fill(0);
        out[0] = self.version;
        out[1..FULLBOX_EXTRA_SIZE].copy_from_slice(&self.flags.to_be_bytes()[1..]);
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let common = broadcast_core::len::fit_u16(self.common.len(), "mvra common count")?;
        Writer::at(out, cursor).u16(common, "NAL substream common")?;
        cursor += U16_LEN;
        for (attribute, value) in &self.common {
            Writer::at(out, cursor).u32(*attribute, "NAL substream attribute")?;
            cursor += U32_LEN;
            Writer::at(out, cursor).u32(*value, "NAL substream value")?;
            cursor += U32_LEN;
        }
        let diff =
            broadcast_core::len::fit_u16(self.differentiating.len(), "mvra differentiating count")?;
        Writer::at(out, cursor).u16(diff, "NAL substream diff")?;
        cursor += U16_LEN;
        for attribute in &self.differentiating {
            Writer::at(out, cursor).u32(*attribute, "NAL substream attribute")?;
            cursor += U32_LEN;
        }
        Ok(cursor)
    }
}

parse_serialize!(MultiviewRelationAttributeBox, MVRA);

impl core::fmt::Display for MultiviewGroupEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Other { entry_type, .. } => write!(f, "{}(0x{:02X})", self.name(), entry_type),
            other => f.write_str(other.name()),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn view_reserved(value: u16) -> u8 {
    (value >> VIEW_ID_BITS) as u8
}

fn view_word(reserved: u8, view_id: u16) -> Result<u16> {
    let reserved =
        broadcast_core::len::fit_bits(u64::from(reserved), VIEW_RESERVED_BITS, "mvcg reserved")?;
    let view_id = broadcast_core::len::fit_bits(u64::from(view_id), VIEW_ID_BITS, "mvcg view id")?;
    Ok(((reserved as u16) << VIEW_ID_BITS) | view_id as u16)
}

fn narrow(value: u64, max: u64) -> Result<u8> {
    let within_syntax = broadcast_core::len::fit_bits(value, BITS_PER_BYTE, "bit field")
        .map_err(|_| Error::InvalidInput("bit field wider than its syntax"))?;
    if within_syntax > max {
        return Err(Error::InvalidInput("bit field wider than its syntax"));
    }
    broadcast_core::len::fit_u8(value as usize, "bit field")
        .map_err(|_| Error::InvalidInput("bit field wider than a byte"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn round<T>(value: &T) -> T
    where
        T: for<'a> Parse<'a, Error = Error> + Serialize<Error = Error>,
    {
        let first = bytes(value);
        let parsed = T::parse(&first).expect("parses");
        let second = bytes(&parsed);
        assert_eq!(second, first, "round trip");
        parsed
    }

    fn bytes<T>(value: &T) -> Vec<u8>
    where
        T: Serialize<Error = Error>,
    {
        let mut out = vec![0u8; value.serialized_len()];
        let written = value.serialize_into(&mut out).expect("serializes");
        out.truncate(written);
        out
    }

    #[test]
    fn every_box_round_trips() {
        let ldep = round(&TierDependencyBox::new(vec![1, 3]));
        assert_eq!(ldep.entries(), [1, 3]);

        let buff = round(&BufferingBox::new(vec![BufferingEntry {
            byte_rate: 1_000_000,
            cpb_size: 4096,
            dpb_size: 8192,
            init_cpb_delay: 10,
            init_dpb_delay: 20,
        }]));
        assert_eq!(buff.entries().len(), 1);
        assert_eq!(buff.entries()[0].byte_rate, 1_000_000);

        let svdr = round(&SvcDependencyRangeBox {
            min_dependency_id: 1,
            min_temporal_id: 2,
            min_quality_id: 3,
            max_dependency_id: 4,
            max_temporal_id: 5,
            max_quality_id: 6,
            reserved: [0, 0],
            trailing: vec![],
        });
        assert_eq!(svdr.minimum(), (1, 2, 3));
        assert_eq!(svdr.maximum(), (4, 5, 6));

        let svip = round(&InitialParameterSetBox::new(vec![1, 2], vec![3]));
        assert_eq!(svip.sps_indices(), [1, 2]);
        assert_eq!(svip.pps_indices(), [3]);

        let svpr = round(&PriorityRangeBox {
            min_priority_id: 2,
            max_priority_id: 9,
            reserved: [0, 0],
            trailing: vec![],
        });
        assert_eq!(svpr.min_priority_id(), 2);
        assert_eq!(svpr.max_priority_id(), 9);

        let static_region = round(&RectRegionBox::static_region(
            3,
            RectRegionCoordinates {
                horizontal_offset: 16,
                vertical_offset: 32,
                width: 640,
                height: 480,
            },
        ));
        assert_eq!(static_region.region().map(|r| r.width), Some(640));
        let dynamic_region = round(&RectRegionBox::dynamic(4));
        assert!(dynamic_region.is_dynamic());
        assert_eq!(dynamic_region.region(), None);

        let tiri = round(&TierInfoBox::new(7, 100, 0, 31, 1280, 720, 1, 2, 50));
        assert_eq!(tiri.tier_id(), 7);
        assert_eq!(tiri.frame_rate(), 50);
        assert_eq!(tiri.discardable(), 1);

        let tibr = round(&TierBitRateBox::new([1, 2, 3, 4, 5, 6]));
        assert_eq!(tibr.tier_avg_bit_rate(), 6);

        let mvcg = round(&MultiviewGroupBox {
            version: 0,
            flags: 0,
            multiview_group_id: 11,
            reserved: 0,
            entries: vec![
                MultiviewGroupEntry::Track { track_id: 1 },
                MultiviewGroupEntry::TrackTier {
                    track_id: 2,
                    tier_id: 3,
                },
                MultiviewGroupEntry::OutputView {
                    output_view_id: 5,
                    reserved: 0,
                },
                MultiviewGroupEntry::ViewRange {
                    start_view_id: 6,
                    view_count: 2,
                    reserved: 0,
                },
            ],
            children: vec![],
            trailing: vec![],
        });
        assert_eq!(mvcg.entries().len(), 4);
        assert_eq!(mvcg.multiview_group_id(), 11);

        let mvra = round(&MultiviewRelationAttributeBox::new(
            vec![(1, 2), (3, 4)],
            vec![5],
        ));
        assert_eq!(mvra.common(), [(1, 2), (3, 4)]);
        assert_eq!(mvra.differentiating(), [5]);
    }
}
