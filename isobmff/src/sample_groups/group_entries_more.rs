//! The ISO/IEC 14496-12:2026 clause 10 sample group entries beyond the ones
//! in `group_entries.rs`: `casg`, `drap`, `pasr` and `stmi`.
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`
//! clauses 10.7.2 (SampleToMetadataItemEntry `stmi`), 10.8.2 (VisualDRAPEntry
//! `drap`), 10.9.2 (PixelAspectRatioEntry `pasr`) and 10.10.2
//! (CleanApertureEntry `casg`).
//!
//! `casg` has the layout of the `clap` CleanApertureBox (clause 12.1.4.2), and
//! `pasr` of its `hSpacing`/`vSpacing` (`pasp`, clause 12.1.4.2); the entry
//! types here are distinct from those box types because the clauses name
//! distinct entry classes.

use alloc::vec::Vec;

use broadcast_core::bits::{BitError, BitReader, BitWriter};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// Width of a `u32` field.
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Width of a signed `i32` field.
const I32_LEN: usize = core::mem::size_of::<i32>();
/// Offset of a second `i32` field.
const SECOND_I32_OFFSET: usize = I32_LEN;
/// Offset of a third `i32` field.
const THIRD_I32_OFFSET: usize = I32_LEN * 2;
/// Offset of a fourth `i32` field.
const FOURTH_I32_OFFSET: usize = I32_LEN * 3;
/// Offset of a fifth `i32` field.
const FIFTH_I32_OFFSET: usize = I32_LEN * 4;
/// Offset of a sixth `i32` field.
const SIXTH_I32_OFFSET: usize = I32_LEN * 5;
/// Offset of a seventh `i32` field.
const SEVENTH_I32_OFFSET: usize = I32_LEN * 6;
/// Offset of an eighth `i32` field.
const EIGHTH_I32_OFFSET: usize = I32_LEN * 7;
/// Number of `signed int(32)` fields of a clean aperture entry.
const CASG_FIELDS: usize = 8;
const CASG_ENTRY_LEN: usize = CASG_FIELDS * I32_LEN;

const DRAP_TYPE_BITS: u32 = 3;
const DRAP_RESERVED_BITS: u32 = 29;
const DRAP_ENTRY_LEN: usize = 4;

const PASR_ENTRY_LEN: usize = U32_LEN + U32_LEN;

const STMI_HEADER_LEN: usize = U32_LEN + U32_LEN;
const STMI_ITEM_LEN: usize = U32_LEN;

macro_rules! entry_impls {
    ($($ty:ty),* $(,)?) => {
        $(
            impl<'a> Parse<'a> for $ty {
                type Error = Error;
                fn parse(bytes: &'a [u8]) -> Result<Self> {
                    <$ty>::parse(bytes)
                }
            }

            impl Serialize for $ty {
                type Error = Error;
                fn serialized_len(&self) -> usize {
                    <$ty>::encoded_len(self)
                }
                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    <$ty>::serialize_into(self, buf)
                }
            }
        )*
    };
}

fn bit_err(what: &'static str) -> impl Fn(BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

fn exact(body: &[u8], len: usize, what: &'static str) -> Result<()> {
    if body.len() != len {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

/// `casg`: CleanApertureEntry (§10.10.2).
///
/// Eight `signed int(32)` fields: width numerator and denominator, height
/// numerator and denominator, horizontal offset numerator and denominator,
/// vertical offset numerator and denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CleanApertureEntry {
    clean_aperture_width_n: i32,
    clean_aperture_width_d: i32,
    clean_aperture_height_n: i32,
    clean_aperture_height_d: i32,
    horiz_off_n: i32,
    horiz_off_d: i32,
    vert_off_n: i32,
    vert_off_d: i32,
}

impl CleanApertureEntry {
    /// An entry with all eight fields as stated.
    #[must_use]
    pub const fn new(
        clean_aperture_width_n: i32,
        clean_aperture_width_d: i32,
        clean_aperture_height_n: i32,
        clean_aperture_height_d: i32,
        horiz_off_n: i32,
        horiz_off_d: i32,
        vert_off_n: i32,
        vert_off_d: i32,
    ) -> Self {
        Self {
            clean_aperture_width_n,
            clean_aperture_width_d,
            clean_aperture_height_n,
            clean_aperture_height_d,
            horiz_off_n,
            horiz_off_d,
            vert_off_n,
            vert_off_d,
        }
    }

    /// `cleanApertureWidthN`.
    #[must_use]
    pub const fn clean_aperture_width_n(&self) -> i32 {
        self.clean_aperture_width_n
    }

    /// `cleanApertureWidthD`.
    #[must_use]
    pub const fn clean_aperture_width_d(&self) -> i32 {
        self.clean_aperture_width_d
    }

    /// `cleanApertureHeightN`.
    #[must_use]
    pub const fn clean_aperture_height_n(&self) -> i32 {
        self.clean_aperture_height_n
    }

    /// `cleanApertureHeightD`.
    #[must_use]
    pub const fn clean_aperture_height_d(&self) -> i32 {
        self.clean_aperture_height_d
    }

    /// `horizOffN`.
    #[must_use]
    pub const fn horiz_off_n(&self) -> i32 {
        self.horiz_off_n
    }

    /// `horizOffD`.
    #[must_use]
    pub const fn horiz_off_d(&self) -> i32 {
        self.horiz_off_d
    }

    /// `vertOffN`.
    #[must_use]
    pub const fn vert_off_n(&self) -> i32 {
        self.vert_off_n
    }

    /// `vertOffD`.
    #[must_use]
    pub const fn vert_off_d(&self) -> i32 {
        self.vert_off_d
    }

    /// The same eight fields as a `clap` CleanApertureBox (clause 12.1.4.2).
    #[must_use]
    pub const fn clean_aperture(&self) -> crate::visual_ext::CleanApertureBox {
        crate::visual_ext::CleanApertureBox {
            clean_aperture_width_n: self.clean_aperture_width_n,
            clean_aperture_width_d: self.clean_aperture_width_d,
            clean_aperture_height_n: self.clean_aperture_height_n,
            clean_aperture_height_d: self.clean_aperture_height_d,
            horiz_off_n: self.horiz_off_n,
            horiz_off_d: self.horiz_off_d,
            vert_off_n: self.vert_off_n,
            vert_off_d: self.vert_off_d,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        CASG_ENTRY_LEN
    }

    /// Parse a `casg` entry body (§10.10.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, CASG_ENTRY_LEN, "casg")?;
        let field =
            |at: usize| -> Result<i32> { Ok(Reader::at(body, at).u32("casg field")? as i32) };
        Ok(Self {
            clean_aperture_width_n: field(0)?,
            clean_aperture_width_d: field(SECOND_I32_OFFSET)?,
            clean_aperture_height_n: field(THIRD_I32_OFFSET)?,
            clean_aperture_height_d: field(FOURTH_I32_OFFSET)?,
            horiz_off_n: field(FIFTH_I32_OFFSET)?,
            horiz_off_d: field(SIXTH_I32_OFFSET)?,
            vert_off_n: field(SEVENTH_I32_OFFSET)?,
            vert_off_d: field(EIGHTH_I32_OFFSET)?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, CASG_ENTRY_LEN, "CleanApertureEntry")?;
        let mut writer = Writer::new(buf);
        for v in [
            self.clean_aperture_width_n,
            self.clean_aperture_width_d,
            self.clean_aperture_height_n,
            self.clean_aperture_height_d,
            self.horiz_off_n,
            self.horiz_off_d,
            self.vert_off_n,
            self.vert_off_d,
        ] {
            writer.u32(v as u32, "casg field")?;
        }
        Ok(writer.position())
    }
}

/// `drap`: VisualDRAPEntry (§10.8.2).
///
/// A `u32` holding `DRAP_type` (3 bits) and 29 reserved bits (kept as read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VisualDrapEntry {
    drap_type: u8,
    reserved: u32,
}

impl VisualDrapEntry {
    /// An entry with zero reserved bits.
    #[must_use]
    pub const fn new(drap_type: u8) -> Self {
        Self {
            drap_type,
            reserved: 0,
        }
    }

    /// `DRAP_type` (3 bits).
    #[must_use]
    pub const fn drap_type(&self) -> u8 {
        self.drap_type
    }

    /// The 29 reserved bits, as read. §10.8.3: parsers shall allow and ignore
    /// entries whose reserved bits are not zero, so they are kept as read.
    #[must_use]
    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    /// Set the reserved bits as read.
    #[must_use]
    pub const fn with_reserved(mut self, reserved: u32) -> Self {
        self.reserved = reserved;
        self
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        DRAP_ENTRY_LEN
    }

    /// Parse a `drap` entry body (§10.8.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, DRAP_ENTRY_LEN, "drap")?;
        let mut bits = BitReader::new(body);
        let drap_type = bits
            .read_bits(DRAP_TYPE_BITS, "drap DRAP_type")
            .map_err(bit_err("drap DRAP_type"))?;
        let reserved = bits
            .read_bits(DRAP_RESERVED_BITS, "drap reserved")
            .map_err(bit_err("drap reserved"))?;
        Ok(Self {
            drap_type: u8::try_from(drap_type).map_err(|_| Error::InvalidInput("drap"))?,
            reserved: u32::try_from(reserved).map_err(|_| Error::InvalidInput("drap"))?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, DRAP_ENTRY_LEN, "VisualDrapEntry")?;
        let mut bits = BitWriter::new(&mut buf[..DRAP_ENTRY_LEN]);
        bits.write_bits(u64::from(self.drap_type), DRAP_TYPE_BITS, "drap DRAP_type")
            .map_err(bit_err("drap DRAP_type"))?;
        bits.write_bits(
            u64::from(self.reserved),
            DRAP_RESERVED_BITS,
            "drap reserved",
        )
        .map_err(bit_err("drap reserved"))?;
        Ok(DRAP_ENTRY_LEN)
    }
}

/// `pasr`: PixelAspectRatioEntry (§10.9.2).
///
/// `hSpacing` and `vSpacing`, both `unsigned int(32)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PixelAspectRatioEntry {
    h_spacing: u32,
    v_spacing: u32,
}

impl PixelAspectRatioEntry {
    /// An entry with the two fields as stated.
    #[must_use]
    pub const fn new(h_spacing: u32, v_spacing: u32) -> Self {
        Self {
            h_spacing,
            v_spacing,
        }
    }

    /// `hSpacing`.
    #[must_use]
    pub const fn h_spacing(&self) -> u32 {
        self.h_spacing
    }

    /// `vSpacing`.
    #[must_use]
    pub const fn v_spacing(&self) -> u32 {
        self.v_spacing
    }

    /// The same two fields as a `pasp` PixelAspectRatioBox (clause 12.1.4.2).
    #[must_use]
    pub const fn pixel_aspect_ratio(&self) -> crate::visual_ext::PixelAspectRatioBox {
        crate::visual_ext::PixelAspectRatioBox {
            h_spacing: self.h_spacing,
            v_spacing: self.v_spacing,
        }
    }

    /// An entry from a `pasp` PixelAspectRatioBox's two fields.
    #[must_use]
    pub const fn from_pixel_aspect_ratio(box_: crate::visual_ext::PixelAspectRatioBox) -> Self {
        Self {
            h_spacing: box_.h_spacing,
            v_spacing: box_.v_spacing,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        PASR_ENTRY_LEN
    }

    /// Parse a `pasr` entry body (§10.9.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, PASR_ENTRY_LEN, "pasr")?;
        let mut reader = Reader::at(body, 0);
        Ok(Self {
            h_spacing: reader.u32("pasr hSpacing")?,
            v_spacing: reader.u32("pasr vSpacing")?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, PASR_ENTRY_LEN, "PixelAspectRatioEntry")?;
        let mut writer = Writer::new(buf);
        writer.u32(self.h_spacing, "pasr hSpacing")?;
        writer.u32(self.v_spacing, "pasr vSpacing")?;
        Ok(writer.position())
    }
}

/// `stmi`: SampleToMetadataItemEntry (§10.7.2).
///
/// `meta_box_handler_type` and `num_items`, then `num_items` `item_id`
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SampleToMetadataItemEntry {
    meta_box_handler_type: u32,
    item_ids: Vec<u32>,
}

impl SampleToMetadataItemEntry {
    /// An entry listing these item ids; `num_items` is their count.
    pub fn new(meta_box_handler_type: u32, item_ids: Vec<u32>) -> Result<Self> {
        u32::try_from(item_ids.len()).map_err(|_| Error::InvalidInput("stmi num_items"))?;
        Ok(Self {
            meta_box_handler_type,
            item_ids,
        })
    }

    /// `meta_box_handler_type`.
    #[must_use]
    pub const fn meta_box_handler_type(&self) -> u32 {
        self.meta_box_handler_type
    }

    /// `num_items`: the number of item ids.
    #[must_use]
    pub fn num_items(&self) -> u32 {
        u32::try_from(self.item_ids.len()).map_or(u32::MAX, |n| n)
    }

    /// `item_id[]`.
    #[must_use]
    pub fn item_ids(&self) -> &[u32] {
        &self.item_ids
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        STMI_HEADER_LEN + self.item_ids.len() * STMI_ITEM_LEN
    }

    /// Parse an `stmi` entry body (§10.7.2). The count is bounded by the bytes
    /// present before anything is allocated.
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, STMI_HEADER_LEN, "stmi")?;
        let mut reader = Reader::at(body, 0);
        let meta_box_handler_type = reader.u32("stmi meta_box_handler_type")?;
        let num_items = reader.u32("stmi num_items")?;
        let count = usize::try_from(num_items).map_err(|_| Error::InvalidInput("stmi count"))?;
        crate::box_support::check_entry_count(
            reader.remaining(),
            STMI_ITEM_LEN,
            count,
            "stmi item_id",
        )?;
        let mut item_ids = Vec::with_capacity(count);
        for _ in 0..count {
            item_ids.push(reader.u32("stmi item_id")?);
        }
        if reader.remaining() != 0 {
            return Err(Error::InvalidInput("stmi trailing bytes"));
        }
        Ok(Self {
            meta_box_handler_type,
            item_ids,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "SampleToMetadataItemEntry")?;
        let num_items = u32::try_from(self.item_ids.len())
            .map_err(|_| Error::InvalidInput("stmi more item ids than num_items holds"))?;
        let mut writer = Writer::new(buf);
        writer.u32(self.meta_box_handler_type, "stmi meta_box_handler_type")?;
        writer.u32(num_items, "stmi num_items")?;
        for id in &self.item_ids {
            writer.u32(*id, "stmi item_id")?;
        }
        Ok(writer.position())
    }
}

entry_impls!(
    CleanApertureEntry,
    VisualDrapEntry,
    PixelAspectRatioEntry,
    SampleToMetadataItemEntry,
);

const AV1F_ENTRY_LEN: usize = 1;

/// `av1f`: AV1ForwardKeyFrameSampleGroupEntry (AV1 ISOBMFF binding 2.5.3):
/// `fwd_distance`, the number of samples to the next Key Frame Dependent
/// Recovery Point (0 means the next sample).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Av1ForwardKeyFrameSampleGroupEntry {
    fwd_distance: u8,
}

impl Av1ForwardKeyFrameSampleGroupEntry {
    /// An entry with the distance as stated.
    #[must_use]
    pub const fn new(fwd_distance: u8) -> Self {
        Self { fwd_distance }
    }

    /// `fwd_distance`.
    #[must_use]
    pub const fn fwd_distance(&self) -> u8 {
        self.fwd_distance
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        AV1F_ENTRY_LEN
    }

    /// Parse a `av1f` entry body (AV1 ISOBMFF binding 2.5.3).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, AV1F_ENTRY_LEN, "av1f")?;
        Ok(Self {
            fwd_distance: body[0],
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, AV1F_ENTRY_LEN, "Av1ForwardKeyFrameSampleGroupEntry")?;
        buf[0] = self.fwd_distance;
        Ok(AV1F_ENTRY_LEN)
    }
}

/// `av1m`: AV1MultiFrameSampleGroupEntry (AV1 ISOBMFF binding 2.6.3): an
/// entry with no fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Av1MultiFrameSampleGroupEntry;

impl Av1MultiFrameSampleGroupEntry {
    /// The entry (it has no fields).
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        0
    }

    /// Parse an `av1m` entry body: the body is empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if !body.is_empty() {
            return Err(Error::InvalidInput("av1m"));
        }
        Ok(Self)
    }

    /// Write the entry body (nothing).
    pub fn serialize_into(&self, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// `av1s`: AV1SwitchFrameSampleGroupEntry (AV1 ISOBMFF binding 2.7.3): an
/// entry with no fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Av1SwitchFrameSampleGroupEntry;

impl Av1SwitchFrameSampleGroupEntry {
    /// The entry (it has no fields).
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        0
    }

    /// Parse an `av1s` entry body: the body is empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if !body.is_empty() {
            return Err(Error::InvalidInput("av1s"));
        }
        Ok(Self)
    }

    /// Write the entry body (nothing).
    pub fn serialize_into(&self, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// `av1M`: AV1MetadataSampleGroupEntry (AV1 ISOBMFF binding 2.8.3): an entry
/// with no fields. Its `grouping_type_parameter` (the `sbgp` box's
/// parameter, not an entry field) carries `metadata_type` (8 bits) and
/// `metadata_specific_parameters` (24 bits); `private/specs/aom_av1_isobmff_binding.html` 2.8.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Av1MetadataSampleGroupEntry;

impl Av1MetadataSampleGroupEntry {
    /// The entry (it has no fields).
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        0
    }

    /// Parse an `av1M` entry body: the body is empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if !body.is_empty() {
            return Err(Error::InvalidInput("av1M"));
        }
        Ok(Self)
    }

    /// Write the entry body (nothing).
    pub fn serialize_into(&self, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// The `av1M` grouping type parameter of AV1 ISOBMFF binding 2.8.3: one byte
/// `metadata_type` and three bytes `metadata_specific_parameters`.
pub const AV1M_METADATA_TYPE_BITS: u32 = 8;
/// Width in bits of `metadata_specific_parameters`.
pub const AV1M_METADATA_SPECIFIC_PARAMETERS_BITS: u32 = 24;

const ANNEX_G_HEADER_LEN: usize = U16_LEN;
const ANNEX_G_POINT_LEN: usize = U32_LEN * 5;
const HRD_POINT_LEN: usize = core::mem::size_of::<u32>() * 5;

/// One operation point of a `3gag` entry (ETSI TS 126 244 Table 9.1,
/// `AnnexGstruc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AnnexGBufferPoint {
    /// `tx_byte_rate`, bytes per second.
    pub tx_byte_rate: u32,
    /// `dec_byte_rate`, bytes per second.
    pub dec_byte_rate: u32,
    /// `pre_dec_buf_size`, bytes.
    pub pre_dec_buf_size: u32,
    /// `init_pre_dec_buf_period`, 90 kHz ticks.
    pub init_pre_dec_buf_period: u32,
    /// `init_post_dec_buf_period`, 90 kHz ticks.
    pub init_post_dec_buf_period: u32,
}

/// `3gag`: 3GPP PSS Annex G sample group entry (ETSI TS 126 244 9.2.1,
/// Table 9.1): `operation_point_count` and that many [`AnnexGBufferPoint`]
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PssAnnexGSampleGroupEntry {
    /// The operation points; `operation_point_count` is their number.
    pub points: Vec<AnnexGBufferPoint>,
}

impl PssAnnexGSampleGroupEntry {
    /// An entry with the points as given.
    #[must_use]
    pub fn new(points: Vec<AnnexGBufferPoint>) -> Self {
        Self { points }
    }

    /// `operation_point_count`: the number of operation points.
    #[must_use]
    pub fn operation_point_count(&self) -> u16 {
        u16::try_from(self.points.len()).map_or(u16::MAX, |n| n)
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        ANNEX_G_HEADER_LEN + self.points.len() * ANNEX_G_POINT_LEN
    }

    /// Parse a `3gag` entry body (ETSI TS 126 244 Table 9.1).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, ANNEX_G_HEADER_LEN, "3gag")?;
        let mut rd = Reader::at(body, 0);
        let operation_point_count = rd.u16("3gag operation_point_count")?;
        if operation_point_count == 0 {
            return Err(Error::InvalidInput("3gag operation_point_count is zero"));
        }
        let count = usize::from(operation_point_count);
        crate::box_support::check_entry_count(
            rd.remaining(),
            ANNEX_G_POINT_LEN,
            count,
            "3gag points",
        )?;
        let mut points = Vec::with_capacity(count);
        for _ in 0..count {
            points.push(AnnexGBufferPoint {
                tx_byte_rate: rd.u32("3gag tx_byte_rate")?,
                dec_byte_rate: rd.u32("3gag dec_byte_rate")?,
                pre_dec_buf_size: rd.u32("3gag pre_dec_buf_size")?,
                init_pre_dec_buf_period: rd.u32("3gag init_pre_dec_buf_period")?,
                init_post_dec_buf_period: rd.u32("3gag init_post_dec_buf_period")?,
            });
        }
        if rd.remaining() != 0 {
            return Err(Error::InvalidInput("3gag trailing bytes"));
        }
        Ok(Self { points })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "PssAnnexGSampleGroupEntry")?;
        let count = u16::try_from(self.points.len()).map_err(|_| {
            Error::InvalidInput("3gag more points than operation_point_count holds")
        })?;
        if count == 0 {
            return Err(Error::InvalidInput("3gag operation_point_count is zero"));
        }
        let mut w = Writer::new(buf);
        w.u16(count, "3gag operation_point_count")?;
        for p in &self.points {
            w.u32(p.tx_byte_rate, "3gag tx_byte_rate")?;
            w.u32(p.dec_byte_rate, "3gag dec_byte_rate")?;
            w.u32(p.pre_dec_buf_size, "3gag pre_dec_buf_size")?;
            w.u32(p.init_pre_dec_buf_period, "3gag init_pre_dec_buf_period")?;
            w.u32(p.init_post_dec_buf_period, "3gag init_post_dec_buf_period")?;
        }
        Ok(w.position())
    }
}

/// One operation point of an `avcb` entry (ETSI TS 126 244 Table 9.2,
/// `AVCHRDstruc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VideoHrdPoint {
    /// `tx_byte_rate`, bytes per second.
    pub tx_byte_rate: u32,
    /// `pre_dec_buf_size`, bytes.
    pub pre_dec_buf_size: u32,
    /// `post_dec_buf_size`, bytes.
    pub post_dec_buf_size: u32,
    /// `init_pre_dec_buf_period`, 90 kHz ticks.
    pub init_pre_dec_buf_period: u32,
    /// `init_post_dec_buf_period`, 90 kHz ticks.
    pub init_post_dec_buf_period: u32,
}

/// `avcb`: video HRD sample group entry (ETSI TS 126 244 9.2.2, Table 9.2):
/// `operation_point_count` and that many [`VideoHrdPoint`] values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VideoHrdSampleGroupEntry {
    /// The operation points; `operation_point_count` is their number.
    pub points: Vec<VideoHrdPoint>,
}

impl VideoHrdSampleGroupEntry {
    /// An entry with the points as given.
    #[must_use]
    pub fn new(points: Vec<VideoHrdPoint>) -> Self {
        Self { points }
    }

    /// `operation_point_count`: the number of operation points.
    #[must_use]
    pub fn operation_point_count(&self) -> u16 {
        u16::try_from(self.points.len()).map_or(u16::MAX, |n| n)
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        U16_LEN + self.points.len() * HRD_POINT_LEN
    }

    /// Parse an `avcb` entry body (ETSI TS 126 244 Table 9.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, core::mem::size_of::<u16>(), "avcb")?;
        let mut rd = Reader::at(body, 0);
        let operation_point_count = rd.u16("avcb operation_point_count")?;
        if operation_point_count == 0 {
            return Err(Error::InvalidInput("avcb operation_point_count is zero"));
        }
        let count = usize::from(operation_point_count);
        crate::box_support::check_entry_count(rd.remaining(), HRD_POINT_LEN, count, "avcb points")?;
        let mut points = Vec::with_capacity(count);
        for _ in 0..count {
            points.push(VideoHrdPoint {
                tx_byte_rate: rd.u32("avcb tx_byte_rate")?,
                pre_dec_buf_size: rd.u32("avcb pre_dec_buf_size")?,
                post_dec_buf_size: rd.u32("avcb post_dec_buf_size")?,
                init_pre_dec_buf_period: rd.u32("avcb init_pre_dec_buf_period")?,
                init_post_dec_buf_period: rd.u32("avcb init_post_dec_buf_period")?,
            });
        }
        if rd.remaining() != 0 {
            return Err(Error::InvalidInput("avcb trailing bytes"));
        }
        Ok(Self { points })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "VideoHrdSampleGroupEntry")?;
        let count = u16::try_from(self.points.len()).map_err(|_| {
            Error::InvalidInput("avcb more points than operation_point_count holds")
        })?;
        if count == 0 {
            return Err(Error::InvalidInput("avcb operation_point_count is zero"));
        }
        let mut w = Writer::new(buf);
        w.u16(count, "avcb operation_point_count")?;
        for p in &self.points {
            w.u32(p.tx_byte_rate, "avcb tx_byte_rate")?;
            w.u32(p.pre_dec_buf_size, "avcb pre_dec_buf_size")?;
            w.u32(p.post_dec_buf_size, "avcb post_dec_buf_size")?;
            w.u32(p.init_pre_dec_buf_period, "avcb init_pre_dec_buf_period")?;
            w.u32(p.init_post_dec_buf_period, "avcb init_post_dec_buf_period")?;
        }
        Ok(w.position())
    }
}

entry_impls!(
    Av1ForwardKeyFrameSampleGroupEntry,
    Av1MultiFrameSampleGroupEntry,
    Av1SwitchFrameSampleGroupEntry,
    Av1MetadataSampleGroupEntry,
    PssAnnexGSampleGroupEntry,
    VideoHrdSampleGroupEntry,
);
