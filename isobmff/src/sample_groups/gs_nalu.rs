//! Sample-group description entries of ISO/IEC 14496-15:2017, typed field by
//! field.
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-sample-groups.md`
//! (transcribed from `private/specs/iso_iec_14496-15_nal_file_format_2017.pdf`)
//! for the AVC sub-sequence and layer entries (5.4.7.2.2 `avss`, 5.4.7.3.2
//! `avll`), the HEVC temporal and sync entries (8.4.4.2 `sync`, 8.4.5.2 `tscl`,
//! 8.4.6.2 `tsas`, 8.4.7.2 `stsa`), the L-HEVC external base layer
//! (9.6.1.2 `lbli`), NAL unit map (10.2.2 `nalm`), tile region (10.3.2
//! `trif`) and layer information (9.6.3.2 `linf`) entries, and the Annex B SVC,
//! MVC and MVD sample groups (B.2.11.2 `scif`, B.2.11.3 `mvif`, B.3.2 `scnm`,
//! B.4.2 `dtrt`, B.5.2 `vipr`).
//!
//! `aud `, `eob `, `eos ` and `pase` are not in the 2017 edition and stay
//! `SgpdEntry::Unknown`.

use alloc::vec::Vec;

use broadcast_core::bits::{BitError, BitReader};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, parse_box};
use crate::error::{Error, Result};
use crate::nalu_scalable::{narrow8, read_fields, write_fields};

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const U48_LEN: usize = 6;

/// One `DependencyInfo` of an `avss` entry (4 bytes).
const AVSS_DEPENDENCY_LEN: usize = U8_LEN + U8_LEN + U16_LEN;
const AVSS_FIXED_LEN: usize = U16_LEN + U8_LEN + U8_LEN;
const AVSS_RESERVED_BITS: u32 = 6;
const AVSS_RATE_RESERVED_BITS: u32 = 7;
const AVLL_RESERVED_BITS: u32 = 7;
const FLAG_BITS: u32 = 1;
const AVSS_AVG_RATE_LEN: usize = U8_LEN + U16_LEN + U16_LEN;

const AVLL_ENTRY_LEN: usize = U8_LEN + U8_LEN + U16_LEN + U16_LEN;

const SYNC_ENTRY_LEN: usize = U8_LEN;
const SYNC_RESERVED_BITS: u32 = 2;
const SYNC_NAL_TYPE_BITS: u32 = 6;

const TSCL_SPACE_BITS: u32 = 2;
const TSCL_PROFILE_IDC_BITS: u32 = 5;
const TSCL_ENTRY_LEN: usize =
    U8_LEN + U8_LEN + U32_LEN + U48_LEN + U8_LEN + U16_LEN + U16_LEN + U8_LEN + U16_LEN;

const LBLI_ENTRY_LEN: usize = U8_LEN + U8_LEN;
const LBLI_HIGH_BITS: u32 = 1;
const LBLI_IRAP_FLAG_BITS: u32 = 1;
const LBLI_NAL_TYPE_BITS: u32 = 6;

const NALM_HEAD_LEN: usize = U8_LEN;
const NALM_RESERVED_BITS: u32 = 6;

const LINF_HEAD_LEN: usize = U8_LEN;
const LINF_LAYER_LEN: usize = U16_LEN + U8_LEN;
const LINF_COUNT_BITS: u32 = 6;
const LINF_COUNT_RESERVED_BITS: u32 = 2;
const LINF_HEAD_RESERVED_BITS: u32 = 2;
const LINF_LAYER_HIGH_BITS: u32 = 4;
const LINF_LAYER_LOW_BITS: u32 = 2;
const LINF_LAYER_LOW_MAX: u8 = (1 << LINF_LAYER_LOW_BITS) - 1;
const LINF_LAYER_SPLIT: u8 = 1 << LINF_LAYER_LOW_BITS;
const LINF_TEMPORAL_ID_BITS: u32 = 3;
const LINF_TAIL_RESERVED_BITS: u32 = 1;
const LINF_FLAGS_BITS: u32 = 7;

fn bits_err(what: &'static str) -> impl Fn(BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

/// `avss`: AVCSubSequenceEntry (5.4.7.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AvcSubSequenceEntry {
    /// `subSequenceIdentifier`.
    pub sub_sequence_identifier: u16,
    /// `layerNumber`.
    pub layer_number: u8,
    /// `durationFlag`.
    pub duration_flag: bool,
    /// `avgRateFlag`.
    pub avg_rate_flag: bool,
    /// The six reserved bits after the flags, as read.
    pub reserved: u8,
    /// `duration` (90 kHz ticks), present when `duration_flag` is set.
    pub duration: Option<u32>,
    /// The seven reserved bits before `accurateStatisticsFlag`, as read.
    pub rate_reserved: u8,
    /// `accurateStatisticsFlag`.
    pub accurate_statistics_flag: bool,
    /// `avgBitRate` (1000 bits/s).
    pub avg_bit_rate: Option<u16>,
    /// `avgFrameRate` (frames/256 s).
    pub avg_frame_rate: Option<u16>,
    /// `dependency[]`.
    pub dependencies: Vec<DependencyInfo>,
}

/// One `DependencyInfo` of an [`AvcSubSequenceEntry`] (5.4.7.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DependencyInfo {
    /// `subSeqDirectionFlag`.
    pub sub_seq_direction_flag: u8,
    /// `layerNumber`.
    pub layer_number: u8,
    /// `subSequenceIdentifier`.
    pub sub_sequence_identifier: u16,
}

impl AvcSubSequenceEntry {
    /// Build an entry with the flags as given and their fields.
    #[must_use]
    pub fn new(sub_sequence_identifier: u16, layer_number: u8) -> Self {
        Self {
            sub_sequence_identifier,
            layer_number,
            ..Default::default()
        }
    }

    /// `body_len`.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        AVSS_FIXED_LEN
            + if self.duration_flag { U32_LEN } else { 0 }
            + if self.avg_rate_flag {
                AVSS_AVG_RATE_LEN
            } else {
                0
            }
            + U8_LEN
            + self.dependencies.len() * AVSS_DEPENDENCY_LEN
    }

    /// Parse an `avss` entry body (5.4.7.2.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, AVSS_FIXED_LEN, "avss")?;
        let mut rd = Reader::at(body, 0);
        let sub_sequence_identifier = rd.u16("avss subSequenceIdentifier")?;
        let layer_number = rd.u8("avss layerNumber")?;
        let flags = rd.u8("avss flags")?;
        let [duration, rate, reserved] = read_fields(
            core::slice::from_ref(&flags),
            [FLAG_BITS, FLAG_BITS, AVSS_RESERVED_BITS],
            "avss flags",
        )?;
        let duration_flag = duration != 0;
        let avg_rate_flag = rate != 0;
        let reserved = narrow8(reserved)?;
        let duration = if duration_flag {
            Some(rd.u32("avss duration")?)
        } else {
            None
        };
        let (rate_reserved, accurate_statistics_flag, avg_bit_rate, avg_frame_rate) =
            if avg_rate_flag {
                let rate_flags = rd.u8("avss rate flags")?;
                let [r, acc] = read_fields(
                    core::slice::from_ref(&rate_flags),
                    [AVSS_RATE_RESERVED_BITS, FLAG_BITS],
                    "avss rate flags",
                )?;
                let acc = acc != 0;
                let r = narrow8(r)?;
                let bit_rate = rd.u16("avss avgBitRate")?;
                let frame_rate = rd.u16("avss avgFrameRate")?;
                (r, acc, Some(bit_rate), Some(frame_rate))
            } else {
                (0, false, None, None)
            };
        let num_references = usize::from(rd.u8("avss numReferences")?);
        crate::box_support::check_entry_count(
            rd.remaining(),
            AVSS_DEPENDENCY_LEN,
            num_references,
            "avss dependency",
        )?;
        let mut dependencies = Vec::with_capacity(num_references);
        for _ in 0..num_references {
            dependencies.push(DependencyInfo {
                sub_seq_direction_flag: rd.u8("avss subSeqDirectionFlag")?,
                layer_number: rd.u8("avss layerNumber")?,
                sub_sequence_identifier: rd.u16("avss subSequenceIdentifier")?,
            });
        }
        if rd.remaining() != 0 {
            return Err(Error::InvalidInput("avss trailing bytes"));
        }
        Ok(Self {
            sub_sequence_identifier,
            layer_number,
            duration_flag,
            avg_rate_flag,
            reserved,
            duration,
            rate_reserved,
            accurate_statistics_flag,
            avg_bit_rate,
            avg_frame_rate,
            dependencies,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "AvcSubSequenceEntry")?;
        let mut w = Writer::new(buf);
        w.u16(self.sub_sequence_identifier, "avss subSequenceIdentifier")?;
        w.u8(self.layer_number, "avss layerNumber")?;
        let mut flags = [0u8; U8_LEN];
        write_fields(
            &mut flags,
            &[
                (u64::from(self.duration_flag), FLAG_BITS),
                (u64::from(self.avg_rate_flag), FLAG_BITS),
                (u64::from(self.reserved), AVSS_RESERVED_BITS),
            ],
            "avss flags",
        )?;
        w.u8(flags[0], "avss flags")?;
        if let Some(d) = self.duration {
            w.u32(d, "avss duration")?;
        } else if self.duration_flag {
            return Err(Error::InvalidInput("avss durationFlag needs duration"));
        }
        if let Some(rate) = self.avg_bit_rate.zip(self.avg_frame_rate) {
            let mut rate_flags = [0u8; U8_LEN];
            write_fields(
                &mut rate_flags,
                &[
                    (u64::from(self.rate_reserved), AVSS_RATE_RESERVED_BITS),
                    (u64::from(self.accurate_statistics_flag), FLAG_BITS),
                ],
                "avss rate flags",
            )?;
            w.u8(rate_flags[0], "avss rate flags")?;
            w.u16(rate.0, "avss avgBitRate")?;
            w.u16(rate.1, "avss avgFrameRate")?;
        }
        w.u8(
            broadcast_core::len::fit_u8(self.dependencies.len(), "numReferences")?,
            "avss numReferences",
        )?;
        for dep in &self.dependencies {
            w.u8(dep.sub_seq_direction_flag, "avss subSeqDirectionFlag")?;
            w.u8(dep.layer_number, "avss layerNumber")?;
            w.u16(dep.sub_sequence_identifier, "avss subSequenceIdentifier")?;
        }
        Ok(w.position())
    }
}

/// `avll`: AVCLayerEntry (5.4.7.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AvcLayerEntry {
    /// `layerNumber`.
    pub layer_number: u8,
    /// The seven reserved bits, as read.
    pub reserved: u8,
    /// `accurateStatisticsFlag`.
    pub accurate_statistics_flag: bool,
    /// `avgBitRate` (1000 bits/s).
    pub avg_bit_rate: u16,
    /// `avgFrameRate` (frames/256 s).
    pub avg_frame_rate: u16,
}

impl AvcLayerEntry {
    /// An entry with the fields as given and no reserved bits set.
    #[must_use]
    pub const fn new(
        layer_number: u8,
        accurate_statistics_flag: bool,
        avg_bit_rate: u16,
        avg_frame_rate: u16,
    ) -> Self {
        Self {
            layer_number,
            reserved: 0,
            accurate_statistics_flag,
            avg_bit_rate,
            avg_frame_rate,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        AVLL_ENTRY_LEN
    }

    /// Parse an `avll` entry body (5.4.7.3.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        if body.len() != AVLL_ENTRY_LEN {
            return Err(Error::InvalidInput("avll"));
        }
        let mut rd = Reader::at(body, 0);
        let layer_number = rd.u8("avll layerNumber")?;
        let flags = rd.u8("avll flags")?;
        let [reserved, accurate] = read_fields(
            core::slice::from_ref(&flags),
            [AVLL_RESERVED_BITS, FLAG_BITS],
            "avll flags",
        )?;
        let accurate = accurate != 0;
        let reserved = narrow8(reserved)?;
        Ok(Self {
            layer_number,
            reserved,
            accurate_statistics_flag: accurate,
            avg_bit_rate: rd.u16("avll avgBitRate")?,
            avg_frame_rate: rd.u16("avll avgFrameRate")?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, AVLL_ENTRY_LEN, "AvcLayerEntry")?;
        let mut w = Writer::new(buf);
        w.u8(self.layer_number, "avll layerNumber")?;
        let mut flags = [0u8; U8_LEN];
        write_fields(
            &mut flags,
            &[
                (u64::from(self.reserved), AVLL_RESERVED_BITS),
                (u64::from(self.accurate_statistics_flag), FLAG_BITS),
            ],
            "avll flags",
        )?;
        w.u8(flags[0], "avll flags")?;
        w.u16(self.avg_bit_rate, "avll avgBitRate")?;
        w.u16(self.avg_frame_rate, "avll avgFrameRate")?;
        Ok(w.position())
    }
}

/// `sync`: SyncSampleEntry (8.4.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SyncSampleEntry {
    /// The two reserved bits, as read.
    pub reserved: u8,
    /// `NAL_unit_type` (6 bits).
    pub nal_unit_type: u8,
}

impl SyncSampleEntry {
    /// An entry with no reserved bits.
    #[must_use]
    pub const fn new(nal_unit_type: u8) -> Self {
        Self {
            reserved: 0,
            nal_unit_type,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        SYNC_ENTRY_LEN
    }

    /// Parse a `sync` entry body (8.4.4.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        if body.len() != SYNC_ENTRY_LEN {
            return Err(Error::InvalidInput("sync"));
        }
        let [reserved, nal_unit_type] =
            read_fields(body, [SYNC_RESERVED_BITS, SYNC_NAL_TYPE_BITS], "sync")?;
        Ok(Self {
            reserved: narrow8(reserved)?,
            nal_unit_type: narrow8(nal_unit_type)?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, SYNC_ENTRY_LEN, "SyncSampleEntry")?;
        write_fields(
            buf,
            &[
                (u64::from(self.reserved), SYNC_RESERVED_BITS),
                (u64::from(self.nal_unit_type), SYNC_NAL_TYPE_BITS),
            ],
            "sync",
        )?;
        Ok(SYNC_ENTRY_LEN)
    }
}

/// `tscl`: TemporalLayerEntry (8.4.5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TemporalLayerEntry {
    /// `temporalLayerId`.
    pub temporal_layer_id: u8,
    /// `tlprofile_space` (2 bits).
    pub tl_profile_space: u8,
    /// `tltier_flag`.
    pub tl_tier_flag: bool,
    /// `tlprofile_idc` (5 bits).
    pub tl_profile_idc: u8,
    /// `tlprofile_compatibility_flags`.
    pub tl_profile_compatibility_flags: u32,
    /// `tlconstraint_indicator_flags` (48 bits).
    pub tl_constraint_indicator_flags: u64,
    /// `tllevel_idc`.
    pub tl_level_idc: u8,
    /// `tlMaxBitRate`.
    pub tl_max_bit_rate: u16,
    /// `tlAvgBitRate`.
    pub tl_avg_bit_rate: u16,
    /// `tlConstantFrameRate`.
    pub tl_constant_frame_rate: u8,
    /// `tlAvgFrameRate`.
    pub tl_avg_frame_rate: u16,
}

impl TemporalLayerEntry {
    /// An entry with the profile byte values set and zero rates.
    #[must_use]
    pub const fn new(
        temporal_layer_id: u8,
        tl_profile_space: u8,
        tl_tier_flag: bool,
        tl_profile_idc: u8,
        tl_profile_compatibility_flags: u32,
        tl_constraint_indicator_flags: u64,
        tl_level_idc: u8,
    ) -> Self {
        Self {
            temporal_layer_id,
            tl_profile_space,
            tl_tier_flag,
            tl_profile_idc,
            tl_profile_compatibility_flags,
            tl_constraint_indicator_flags,
            tl_level_idc,
            tl_max_bit_rate: 0,
            tl_avg_bit_rate: 0,
            tl_constant_frame_rate: 0,
            tl_avg_frame_rate: 0,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        TSCL_ENTRY_LEN
    }

    /// Parse a `tscl` entry body (8.4.5.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        if body.len() != TSCL_ENTRY_LEN {
            return Err(Error::InvalidInput("tscl"));
        }
        let mut rd = Reader::at(body, 0);
        let temporal_layer_id = rd.u8("tscl temporalLayerId")?;
        let profile = rd.u8("tscl profile")?;
        let [space, tier, idc] = read_fields(
            core::slice::from_ref(&profile),
            [TSCL_SPACE_BITS, FLAG_BITS, TSCL_PROFILE_IDC_BITS],
            "tscl profile",
        )?;
        let tl_profile_space = narrow8(space)?;
        let tl_tier_flag = tier != 0;
        let tl_profile_idc = narrow8(idc)?;
        let compat = rd.u32("tscl tlprofile_compatibility_flags")?;
        let constraint = rd.u48("tscl tlconstraint_indicator_flags")?;
        let level = rd.u8("tscl tllevel_idc")?;
        let max_br = rd.u16("tscl tlMaxBitRate")?;
        let avg_br = rd.u16("tscl tlAvgBitRate")?;
        let cfr = rd.u8("tscl tlConstantFrameRate")?;
        let avg_fr = rd.u16("tscl tlAvgFrameRate")?;
        Ok(Self {
            temporal_layer_id,
            tl_profile_space,
            tl_tier_flag,
            tl_profile_idc,
            tl_profile_compatibility_flags: compat,
            tl_constraint_indicator_flags: constraint,
            tl_level_idc: level,
            tl_max_bit_rate: max_br,
            tl_avg_bit_rate: avg_br,
            tl_constant_frame_rate: cfr,
            tl_avg_frame_rate: avg_fr,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, TSCL_ENTRY_LEN, "TemporalLayerEntry")?;
        let mut w = Writer::new(buf);
        w.u8(self.temporal_layer_id, "tscl temporalLayerId")?;
        let mut profile = [0u8; U8_LEN];
        write_fields(
            &mut profile,
            &[
                (u64::from(self.tl_profile_space), TSCL_SPACE_BITS),
                (u64::from(self.tl_tier_flag), FLAG_BITS),
                (u64::from(self.tl_profile_idc), TSCL_PROFILE_IDC_BITS),
            ],
            "tscl profile",
        )?;
        w.u8(profile[0], "tscl profile")?;
        w.u32(
            self.tl_profile_compatibility_flags,
            "tscl tlprofile_compatibility_flags",
        )?;
        let constraint = broadcast_core::len::fit_bits(
            self.tl_constraint_indicator_flags,
            u64::BITS - u16::BITS,
            "tlconstraint_indicator_flags",
        )?;
        w.bytes(
            &constraint.to_be_bytes()[U16_LEN..],
            "tscl tlconstraint_indicator_flags",
        )?;
        w.u8(self.tl_level_idc, "tscl tllevel_idc")?;
        w.u16(self.tl_max_bit_rate, "tscl tlMaxBitRate")?;
        w.u16(self.tl_avg_bit_rate, "tscl tlAvgBitRate")?;
        w.u8(self.tl_constant_frame_rate, "tscl tlConstantFrameRate")?;
        w.u16(self.tl_avg_frame_rate, "tscl tlAvgFrameRate")?;
        Ok(w.position())
    }
}

/// `tsas`: TemporalSubLayerEntry (8.4.6.2): an entry with no fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TemporalSubLayerEntry;

impl TemporalSubLayerEntry {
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

    /// Parse a `tsas` entry body: the body is empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if !body.is_empty() {
            return Err(Error::InvalidInput("tsas"));
        }
        Ok(Self)
    }

    /// Write the entry body (nothing).
    pub fn serialize_into(&self, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// `stsa`: StepwiseTemporalLayerEntry (8.4.7.2): an entry with no fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StepwiseTemporalLayerEntry;

impl StepwiseTemporalLayerEntry {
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

    /// Parse an `stsa` entry body: the body is empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if !body.is_empty() {
            return Err(Error::InvalidInput("stsa"));
        }
        Ok(Self)
    }

    /// Write the entry body (nothing).
    pub fn serialize_into(&self, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// `lbli`: LhvcExternalBaseLayerInfo (9.6.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LhvcExternalBaseLayerInfo {
    /// `bl_irap_pic_flag`.
    pub bl_irap_pic_flag: bool,
    /// `bl_irap_nal_unit_type` (6 bits).
    pub bl_irap_nal_unit_type: u8,
    /// `sample_offset`.
    pub sample_offset: i8,
}

impl LhvcExternalBaseLayerInfo {
    /// An entry with the fields as given.
    #[must_use]
    pub const fn new(bl_irap_pic_flag: bool, bl_irap_nal_unit_type: u8, sample_offset: i8) -> Self {
        Self {
            bl_irap_pic_flag,
            bl_irap_nal_unit_type,
            sample_offset,
        }
    }

    /// The entry body length.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        LBLI_ENTRY_LEN
    }

    /// Parse an `lbli` entry body (9.6.1.2). The reserved bit (`'1'b` in the
    /// syntax) is carried as read: it is the high bit of the first byte.
    pub fn parse(body: &[u8]) -> Result<Self> {
        if body.len() != LBLI_ENTRY_LEN {
            return Err(Error::InvalidInput("lbli"));
        }
        let mut bits = BitReader::new(&body[..U8_LEN]);
        let _reserved = bits
            .read_bits(LBLI_HIGH_BITS, "lbli reserved")
            .map_err(bits_err("lbli reserved"))?;
        let irap = bits
            .read_bits(LBLI_IRAP_FLAG_BITS, "lbli bl_irap_pic_flag")
            .map_err(bits_err("lbli"))?;
        let nal_type = bits
            .read_bits(LBLI_NAL_TYPE_BITS, "lbli bl_irap_nal_unit_type")
            .map_err(bits_err("lbli"))?;
        Ok(Self {
            bl_irap_pic_flag: irap != 0,
            bl_irap_nal_unit_type: u8::try_from(nal_type)
                .map_err(|_| Error::InvalidInput("lbli"))?,
            sample_offset: body[1] as i8,
        })
    }

    /// Write the entry body with the reserved bit set (`'1'b`).
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, LBLI_ENTRY_LEN, "LhvcExternalBaseLayerInfo")?;
        write_fields(
            &mut buf[..U8_LEN],
            &[
                (1, LBLI_HIGH_BITS),
                (u64::from(self.bl_irap_pic_flag), LBLI_IRAP_FLAG_BITS),
                (u64::from(self.bl_irap_nal_unit_type), LBLI_NAL_TYPE_BITS),
            ],
            "lbli",
        )?;
        buf[1] = self.sample_offset as u8;
        Ok(LBLI_ENTRY_LEN)
    }
}

/// One entry of a `nalm` map: a `(nalu_start_number, group_id)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NaluMapRun {
    /// `NALU_start_number` (1-based NAL unit index of the run; 8 or 16 bits
    /// by `large_size`), present only when the entry has `rle` set.
    pub nalu_start_number: Option<u16>,
    /// `groupID`.
    pub group_id: u16,
}

/// `nalm`: NALUMapEntry (10.2.2).
///
/// The meaning of a `group_id` is not in this entry: it names an entry of the
/// sample group description whose grouping type the `sbgp` box of type
/// `nalm` gives in its `grouping_type_parameter` (for HEVC tiles `trif`,
/// clause 10.3). `group_id` is kept as the `u16` the clause states.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NaluMapEntry {
    /// The six reserved bits, as read.
    pub reserved: u8,
    /// `large_size`: 16-bit counts.
    pub large_size: bool,
    /// `rle`: run-length encoding in use.
    pub rle: bool,
    /// `entry_count` as carried (8 or 16 bits by `large_size`).
    pub entry_count: u32,
    /// The entries; their `nalu_start_number` is `Some` only with `rle`.
    pub entries: Vec<NaluMapRun>,
}

impl NaluMapEntry {
    /// An entry with the fields as given.
    #[must_use]
    pub fn new(large_size: bool, rle: bool, entries: Vec<NaluMapRun>) -> Self {
        Self {
            reserved: 0,
            large_size,
            rle,
            entry_count: u32::try_from(entries.len()).unwrap_or(u32::MAX),
            entries,
        }
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        let count_len = if self.large_size { U16_LEN } else { U8_LEN };
        let start_len = if self.rle { count_len } else { 0 };
        NALM_HEAD_LEN + count_len + self.entries.len() * (start_len + U16_LEN)
    }

    /// Parse a `nalm` entry body (10.2.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, NALM_HEAD_LEN, "nalm")?;
        let mut rd = Reader::at(body, 0);
        let flags = rd.u8("nalm flags")?;
        let [reserved, large, rle] = read_fields(
            core::slice::from_ref(&flags),
            [NALM_RESERVED_BITS, FLAG_BITS, FLAG_BITS],
            "nalm flags",
        )?;
        let reserved = narrow8(reserved)?;
        let large_size = large != 0;
        let rle = rle != 0;
        let entry_count = if large_size {
            u32::from(rd.u16("nalm entry_count")?)
        } else {
            u32::from(rd.u8("nalm entry_count")?)
        };
        let start_len = if rle {
            if large_size { U16_LEN } else { U8_LEN }
        } else {
            0
        };
        let per = start_len + U16_LEN;
        let count = usize::try_from(entry_count).map_err(|_| Error::InvalidInput("nalm count"))?;
        crate::box_support::check_entry_count(rd.remaining(), per, count, "nalm entries")?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let nalu_start_number = if rle {
                Some(if large_size {
                    rd.u16("nalm NALU_start_number")?
                } else {
                    u16::from(rd.u8("nalm NALU_start_number")?)
                })
            } else {
                None
            };
            let group_id = rd.u16("nalm groupID")?;
            entries.push(NaluMapRun {
                nalu_start_number,
                group_id,
            });
        }
        if rd.remaining() != 0 {
            return Err(Error::InvalidInput("nalm trailing bytes"));
        }
        Ok(Self {
            reserved,
            large_size,
            rle,
            entry_count,
            entries,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "NaluMapEntry")?;
        if usize::try_from(self.entry_count).ok() != Some(self.entries.len()) {
            return Err(Error::InvalidInput(
                "nalm entry_count differs from the entries",
            ));
        }
        let mut w = Writer::new(buf);
        let mut flags = [0u8; U8_LEN];
        write_fields(
            &mut flags,
            &[
                (u64::from(self.reserved), NALM_RESERVED_BITS),
                (u64::from(self.large_size), FLAG_BITS),
                (u64::from(self.rle), FLAG_BITS),
            ],
            "nalm flags",
        )?;
        w.u8(flags[0], "nalm flags")?;
        if self.large_size {
            w.u16(
                u16::try_from(self.entry_count).map_err(|_| Error::InvalidInput("nalm count"))?,
                "nalm entry_count",
            )?;
        } else {
            w.u8(
                u8::try_from(self.entry_count).map_err(|_| Error::InvalidInput("nalm count"))?,
                "nalm entry_count",
            )?;
        }
        for e in &self.entries {
            if self.rle {
                let start = e
                    .nalu_start_number
                    .ok_or(Error::InvalidInput("nalm rle needs NALU_start_number"))?;
                if self.large_size {
                    w.u16(start, "nalm NALU_start_number")?;
                } else {
                    w.u8(
                        u8::try_from(start).map_err(|_| {
                            Error::InvalidInput("nalm NALU_start_number wider than 8 bits")
                        })?,
                        "nalm NALU_start_number",
                    )?;
                }
            } else if e.nalu_start_number.is_some() {
                return Err(Error::InvalidInput(
                    "nalm without rle has no NALU_start_number",
                ));
            }
            w.u16(e.group_id, "nalm groupID")?;
        }
        Ok(w.position())
    }
}

/// One layer line of a `linf` entry (3 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LayerInfoLayer {
    /// `layer_id` (6 bits).
    pub layer_id: u8,
    /// `min_TemporalId` (3 bits).
    pub min_temporal_id: u8,
    /// `max_TemporalId` (3 bits).
    pub max_temporal_id: u8,
    /// `sub_layer_presence_flags` (7 bits).
    pub sub_layer_presence_flags: u8,
    /// `irap_gdr_pics_in_layer_only_flag` (the conformance layout only).
    pub irap_gdr_pics_in_layer_only_flag: bool,
    /// `completeness_flag` (the conformance layout only).
    pub completeness_flag: bool,
}

impl LayerInfoLayer {
    /// A layer line with the fields as given.
    #[must_use]
    pub const fn new(
        layer_id: u8,
        min_temporal_id: u8,
        max_temporal_id: u8,
        sub_layer_presence_flags: u8,
    ) -> Self {
        Self {
            layer_id,
            min_temporal_id,
            max_temporal_id,
            sub_layer_presence_flags,
            irap_gdr_pics_in_layer_only_flag: false,
            completeness_flag: false,
        }
    }
}

/// `linf`: LayerInfoGroupEntry (9.6.3.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LayerInfoGroupEntry {
    /// `num_layers_in_track` (6 bits).
    pub num_layers_in_track: u8,
    /// `layer_id`, `min_TemporalId`, `max_TemporalId`,
    /// `sub_layer_presence_flags` per layer.
    pub layers: Vec<LayerInfoLayer>,
    /// The reserved bits of each layer's record, in order, as read.
    pub reserved: Vec<u8>,
    /// The two reserved bits of each layer's third byte (bits 6..5), as read.
    pub reserved_tail: Vec<u8>,
}

impl LayerInfoGroupEntry {
    /// An entry with the layers as given and no reserved bits set.
    #[must_use]
    pub fn new(layers: Vec<LayerInfoLayer>) -> Option<Self> {
        let n = u8::try_from(layers.len()).ok()?;
        Some(Self {
            num_layers_in_track: n,
            reserved: alloc::vec![0; layers.len()],
            reserved_tail: alloc::vec![0; layers.len()],
            layers,
        })
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        LINF_HEAD_LEN + self.layers.len() * LINF_LAYER_LEN
    }

    /// Parse a `linf` entry body (9.6.3.2).
    ///
    /// `num_layers_in_track(6)` then three bytes per layer as the MPEG
    /// FileFormatConformance 2022 syntax writes them
    /// (`third_party/mpeg-ff-conformance/data/standard_features/14496-15/sample_groups.json`):
    /// `bit(2) reserved`, `irap_gdr_pics_in_layer_only_flag`,
    /// `completeness_flag`, `layer_id(6)`, `min_TemporalId(3)`,
    /// `max_TemporalId(3)`, `bit(1) reserved`, `sub_layer_presence_flags(7)`.
    /// The 2017 clause 9.6.3.2 (transcribed in
    /// `iso-iec-14496-15-2017-sample-groups.md`) has four reserved bits
    /// before `layer_id` and no reserved bit before the flags instead. Real
    /// conformance files (`published/nalu/hevc/hevc_hev1_hev2_extractors.mp4`)
    /// follow the conformance syntax, whose layout is read here.
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, LINF_HEAD_LEN, "linf")?;
        let [head_reserved, num_layers] = read_fields(
            body,
            [LINF_COUNT_RESERVED_BITS, LINF_COUNT_BITS],
            "linf head",
        )?;
        let num_layers_in_track = narrow8(num_layers)?;
        let count = usize::from(num_layers_in_track);
        if body.len() != LINF_HEAD_LEN + count * LINF_LAYER_LEN {
            return Err(Error::InvalidInput(
                "linf body length does not match its count",
            ));
        }
        let mut layers = Vec::with_capacity(count);
        let mut reserved = Vec::new();
        let mut reserved_tail = Vec::new();
        for chunk in body[LINF_HEAD_LEN..].chunks_exact(LINF_LAYER_LEN) {
            let [
                high_res,
                irap,
                complete,
                layer_hi,
                layer_lo,
                min_t,
                max_t,
                low_res,
                flags,
            ] = read_fields(
                chunk,
                [
                    LINF_HEAD_RESERVED_BITS,
                    FLAG_BITS,
                    FLAG_BITS,
                    LINF_LAYER_HIGH_BITS,
                    LINF_LAYER_LOW_BITS,
                    LINF_TEMPORAL_ID_BITS,
                    LINF_TEMPORAL_ID_BITS,
                    FLAG_BITS,
                    LINF_FLAGS_BITS,
                ],
                "linf layer",
            )?;
            reserved.push(narrow8(high_res)?);
            reserved_tail.push(narrow8(low_res)?);
            layers.push(LayerInfoLayer {
                layer_id: narrow8(layer_hi * u64::from(LINF_LAYER_SPLIT) + layer_lo)?,
                min_temporal_id: narrow8(min_t)?,
                max_temporal_id: narrow8(max_t)?,
                sub_layer_presence_flags: narrow8(flags)?,
                irap_gdr_pics_in_layer_only_flag: irap != 0,
                completeness_flag: complete != 0,
            });
        }
        let _ = head_reserved;
        Ok(Self {
            num_layers_in_track,
            layers,
            reserved,
            reserved_tail,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "LayerInfoGroupEntry")?;
        if usize::from(self.num_layers_in_track) != self.layers.len() {
            return Err(Error::InvalidInput(
                "linf num_layers_in_track differs from the list",
            ));
        }
        if self.reserved.len() != self.layers.len() || self.reserved_tail.len() != self.layers.len()
        {
            return Err(Error::InvalidInput(
                "linf reserved bits differ from the layers",
            ));
        }
        write_fields(
            buf,
            &[
                (0, LINF_COUNT_RESERVED_BITS),
                (u64::from(self.num_layers_in_track), LINF_COUNT_BITS),
            ],
            "linf head",
        )?;
        for (i, l) in self.layers.iter().enumerate() {
            write_fields(
                &mut buf
                    [LINF_HEAD_LEN + i * LINF_LAYER_LEN..LINF_HEAD_LEN + (i + 1) * LINF_LAYER_LEN],
                &[
                    (u64::from(self.reserved[i]), LINF_HEAD_RESERVED_BITS),
                    (u64::from(l.irap_gdr_pics_in_layer_only_flag), FLAG_BITS),
                    (u64::from(l.completeness_flag), FLAG_BITS),
                    (
                        u64::from(l.layer_id / LINF_LAYER_SPLIT),
                        LINF_LAYER_HIGH_BITS,
                    ),
                    (
                        u64::from(broadcast_core::len::fit_mask(
                            l.layer_id % LINF_LAYER_SPLIT,
                            LINF_LAYER_LOW_MAX,
                            "linf layer_id",
                        )?),
                        LINF_LAYER_LOW_BITS,
                    ),
                    (u64::from(l.min_temporal_id), LINF_TEMPORAL_ID_BITS),
                    (u64::from(l.max_temporal_id), LINF_TEMPORAL_ID_BITS),
                    (u64::from(self.reserved_tail[i]), LINF_TAIL_RESERVED_BITS),
                    (u64::from(l.sub_layer_presence_flags), LINF_FLAGS_BITS),
                ],
                "linf layer",
            )?;
        }
        Ok(need)
    }
}
/// `scnm`: ScalableNALUMapEntry (B.3.2).
///
/// Its `group_id` values name entries of the `scif` or `mvif` sample group
/// description of the same track (Annex B.2.11); the entry carries no other
/// dependency.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ScalableNaluMapEntry {
    /// The 8 reserved bits, as read.
    pub reserved: u8,
    /// `NALU_count`.
    pub nalu_count: u8,
    /// `groupID[]`.
    pub group_ids: Vec<u8>,
}

impl ScalableNaluMapEntry {
    /// An entry with the group ids as given and no reserved bits set.
    #[must_use]
    pub fn new(group_ids: Vec<u8>) -> Option<Self> {
        let n = u8::try_from(group_ids.len()).ok()?;
        Some(Self {
            reserved: 0,
            nalu_count: n,
            group_ids,
        })
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        U8_LEN + U8_LEN + self.group_ids.len()
    }

    /// Parse an `scnm` entry body (B.3.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, U8_LEN + U8_LEN, "scnm")?;
        let reserved = body[0];
        let nalu_count = body[1];
        let header_len = U8_LEN + U8_LEN;
        if body.len() != header_len + usize::from(nalu_count) {
            return Err(Error::InvalidInput(
                "scnm body length does not match NALU_count",
            ));
        }
        Ok(Self {
            reserved,
            nalu_count,
            group_ids: body[U8_LEN + U8_LEN..].to_vec(),
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "ScalableNaluMapEntry")?;
        if usize::from(self.nalu_count) != self.group_ids.len() {
            return Err(Error::InvalidInput("scnm NALU_count differs from the list"));
        }
        buf[0] = self.reserved;
        buf[1] = self.nalu_count;
        let header_len = U8_LEN + U8_LEN;
        buf[header_len..need].copy_from_slice(&self.group_ids);
        Ok(need)
    }
}

/// One `(tierID, delta)` of a `dtrt` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DecodeRetimingTier {
    /// `tierID`.
    pub tier_id: u16,
    /// `delta`.
    pub delta: i16,
}

const DTRT_TIER_LEN: usize = U16_LEN + U16_LEN;

/// `dtrt`: DecodeRetimingEntry (B.4.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DecodeRetimingEntry {
    /// `tierCount`.
    pub tier_count: u8,
    /// The tiers, ordered by increasing `tier_id` as the clause requires.
    pub tiers: Vec<DecodeRetimingTier>,
}

impl DecodeRetimingEntry {
    /// An entry with the tiers as given.
    #[must_use]
    pub fn new(tiers: Vec<DecodeRetimingTier>) -> Option<Self> {
        let n = u8::try_from(tiers.len()).ok()?;
        Some(Self {
            tier_count: n,
            tiers,
        })
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        U8_LEN + self.tiers.len() * DTRT_TIER_LEN
    }

    /// Parse a `dtrt` entry body (B.4.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, U8_LEN, "dtrt")?;
        let tier_count = body[0];
        let count = usize::from(tier_count);
        if body.len() != U8_LEN + count * DTRT_TIER_LEN {
            return Err(Error::InvalidInput(
                "dtrt body length does not match tierCount",
            ));
        }
        let mut rd = Reader::at(body, U8_LEN);
        let mut tiers = Vec::with_capacity(count);
        for _ in 0..count {
            tiers.push(DecodeRetimingTier {
                tier_id: rd.u16("dtrt tierID")?,
                delta: rd.i16("dtrt delta")?,
            });
        }
        Ok(Self { tier_count, tiers })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "DecodeRetimingEntry")?;
        if usize::from(self.tier_count) != self.tiers.len() {
            return Err(Error::InvalidInput("dtrt tierCount differs from the list"));
        }
        buf[0] = self.tier_count;
        let mut w = Writer::at(buf, U8_LEN);
        for t in &self.tiers {
            w.u16(t.tier_id, "dtrt tierID")?;
            w.i16(t.delta, "dtrt delta")?;
        }
        Ok(w.position())
    }
}

/// `vipr`: ViewPriorityEntry (B.5.2): the payload of a `vipr` box, the
/// same structure as [`crate::nalu_scalable::ViewPriorityBox`] without its
/// box header. The body is a whole number of 6-byte triplets: `reserved(6)`,
/// `view_id(10)`, `content_priority_id(32)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ViewPriorityEntry {
    /// The views, as the box's list.
    views: Vec<crate::nalu_scalable::ViewPriority>,
}

impl ViewPriorityEntry {
    /// An entry with the views as given.
    #[must_use]
    pub fn new(views: Vec<crate::nalu_scalable::ViewPriority>) -> Self {
        Self { views }
    }

    /// The view priorities.
    #[must_use]
    pub fn views(&self) -> &[crate::nalu_scalable::ViewPriority] {
        &self.views
    }

    /// The entry body length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        let single = core::mem::size_of::<u16>() + U32_LEN;
        self.views.len() * single
    }

    /// Parse a `vipr` entry body (B.5.2). A body that is not a whole number
    /// of triplets is refused.
    pub fn parse(body: &[u8]) -> Result<Self> {
        let boxed = crate::nalu_scalable::ViewPriorityBox::parse_body(body)?;
        if !boxed.trailing().is_empty() {
            return Err(Error::InvalidInput("vipr body is not whole triplets"));
        }
        Ok(Self {
            views: boxed.views().to_vec(),
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.encoded_len();
        need_out(buf, need, "ViewPriorityEntry")?;
        let boxed = crate::nalu_scalable::ViewPriorityBox::new(self.views.clone());
        let mut whole = alloc::vec![0u8; boxed.serialized_len()];
        boxed.serialize_into(&mut whole)?;
        let body = &whole[BOX_HEADER_MIN_SIZE..];
        buf[..body.len()].copy_from_slice(body);
        Ok(need)
    }
}

/// One child box of a primary [`ScalableGroupEntry`] or
/// [`MultiviewGroupEntry`] (Annex B.2.11): typed where the crate types the
/// box, otherwise its four-CC and body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NaluGroupChild {
    /// `tiri` TierInfoBox.
    TierInfo(crate::nalu_substream::TierInfoBox),
    /// `svdr` SVCDependencyRangeBox.
    SvcDependencyRange(crate::nalu_substream::SvcDependencyRangeBox),
    /// `svpr` PriorityRangeBox.
    PriorityRange(crate::nalu_substream::PriorityRangeBox),
    /// `tibr` TierBitRateBox.
    TierBitRate(crate::nalu_substream::TierBitRateBox),
    /// `rrgn` RectRegionBox.
    RectRegion(crate::nalu_substream::RectRegionBox),
    /// `buff` BufferingBox.
    Buffering(crate::nalu_substream::BufferingBox),
    /// `ldep` TierDependencyBox.
    TierDependency(crate::nalu_substream::TierDependencyBox),
    /// `svip` InitialParameterSetBox.
    InitialParameterSet(crate::nalu_substream::InitialParameterSetBox),
    /// `iroi` IroiInfoBox.
    IroiInfo(crate::nalu_scalable::IroiInfoBox),
    /// `sinf` ProtectionSchemeInfoBox.
    ProtectionScheme(alloc::boxed::Box<crate::cenc::ProtectionSchemeInfoBox>),
    /// `tran` TranscodingInfoBox.
    TranscodingInfo(crate::avc_config::TranscodingInfoBox),
    /// `vwid` ViewIdentifierBox.
    ViewIdentifier(crate::nalu_scalable::ViewIdentifierBox),
    /// `vipr` ViewPriorityBox.
    ViewPriority(crate::nalu_scalable::ViewPriorityBox),
    /// A child box this crate does not type, its four-CC and whole box bytes.
    Unknown {
        /// Four-character box type.
        box_type: [u8; BOX_TYPE_SIZE],
        /// The whole box as read (header included), kept byte for byte.
        bytes: Vec<u8>,
    },
}

/// Parse one child box of a primary `scif`/`mvif` entry into the crate's
/// typed box where one exists; anything else keeps its bytes.
fn parse_group_child(box_bytes: &[u8]) -> Result<NaluGroupChild> {
    use crate::nalu_scalable::{IROI, VWID};
    use crate::nalu_substream::{BUFF, LDEP, RRGN, SVDR, SVIP, SVPR, TIBR, TIRI};
    let (item, consumed) = parse_box(box_bytes)?;
    if consumed != box_bytes.len() {
        return Err(Error::InvalidInput("scif/mvif child box length"));
    }
    let four_cc = item.header.box_type.get();
    Ok(match four_cc {
        _ if four_cc == TIRI => {
            NaluGroupChild::TierInfo(crate::nalu_substream::TierInfoBox::parse(box_bytes)?)
        }
        _ if four_cc == SVDR => NaluGroupChild::SvcDependencyRange(
            crate::nalu_substream::SvcDependencyRangeBox::parse(box_bytes)?,
        ),
        _ if four_cc == SVPR => NaluGroupChild::PriorityRange(
            crate::nalu_substream::PriorityRangeBox::parse(box_bytes)?,
        ),
        _ if four_cc == TIBR => {
            NaluGroupChild::TierBitRate(crate::nalu_substream::TierBitRateBox::parse(box_bytes)?)
        }
        _ if four_cc == RRGN => {
            NaluGroupChild::RectRegion(crate::nalu_substream::RectRegionBox::parse(box_bytes)?)
        }
        _ if four_cc == BUFF => {
            NaluGroupChild::Buffering(crate::nalu_substream::BufferingBox::parse(box_bytes)?)
        }
        _ if four_cc == LDEP => NaluGroupChild::TierDependency(
            crate::nalu_substream::TierDependencyBox::parse(box_bytes)?,
        ),
        _ if four_cc == SVIP => NaluGroupChild::InitialParameterSet(
            crate::nalu_substream::InitialParameterSetBox::parse(box_bytes)?,
        ),
        _ if four_cc == IROI => {
            NaluGroupChild::IroiInfo(crate::nalu_scalable::IroiInfoBox::parse(box_bytes)?)
        }
        _ if four_cc == VWID => NaluGroupChild::ViewIdentifier(
            crate::nalu_scalable::ViewIdentifierBox::parse(box_bytes)?,
        ),
        _ if four_cc == crate::nalu_scalable::VIPR => {
            NaluGroupChild::ViewPriority(crate::nalu_scalable::ViewPriorityBox::parse(box_bytes)?)
        }
        _ if four_cc == *b"sinf" => NaluGroupChild::ProtectionScheme(alloc::boxed::Box::new(
            crate::cenc::ProtectionSchemeInfoBox::parse(box_bytes)?,
        )),
        _ if four_cc == crate::avc_config::TRAN => NaluGroupChild::TranscodingInfo(
            crate::avc_config::TranscodingInfoBox::parse(box_bytes)?,
        ),
        _ => NaluGroupChild::Unknown {
            box_type: four_cc,
            bytes: box_bytes.to_vec(),
        },
    })
}

impl NaluGroupChild {
    fn serialize_body(&self, out: &mut [u8]) -> Result<usize> {
        fn put<E: Serialize<Error = Error>>(out: &mut [u8], v: &E) -> Result<usize> {
            let need = v.serialized_len();
            need_out(out, need, "scif/mvif child")?;
            v.serialize_into(&mut out[..need])
        }
        match self {
            Self::TierInfo(v) => put(out, v),
            Self::SvcDependencyRange(v) => put(out, v),
            Self::PriorityRange(v) => put(out, v),
            Self::TierBitRate(v) => put(out, v),
            Self::RectRegion(v) => put(out, v),
            Self::Buffering(v) => put(out, v),
            Self::TierDependency(v) => put(out, v),
            Self::InitialParameterSet(v) => put(out, v),
            Self::IroiInfo(v) => put(out, v),
            Self::ProtectionScheme(v) => put(out, v.as_ref()),
            Self::TranscodingInfo(v) => put(out, v),
            Self::ViewIdentifier(v) => put(out, v),
            Self::ViewPriority(v) => put(out, v),
            Self::Unknown { bytes, .. } => {
                need_out(out, bytes.len(), "scif/mvif child")?;
                out[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }
        }
    }

    fn length(&self) -> Result<usize> {
        match self {
            Self::Unknown { bytes, .. } => Ok(bytes.len()),
            Self::TierInfo(v) => Ok(v.serialized_len()),
            Self::SvcDependencyRange(v) => Ok(v.serialized_len()),
            Self::PriorityRange(v) => Ok(v.serialized_len()),
            Self::TierBitRate(v) => Ok(v.serialized_len()),
            Self::RectRegion(v) => Ok(v.serialized_len()),
            Self::Buffering(v) => Ok(v.serialized_len()),
            Self::TierDependency(v) => Ok(v.serialized_len()),
            Self::InitialParameterSet(v) => Ok(v.serialized_len()),
            Self::IroiInfo(v) => Ok(v.serialized_len()),
            Self::ProtectionScheme(v) => Ok(v.serialized_len()),
            Self::TranscodingInfo(v) => Ok(v.serialized_len()),
            Self::ViewIdentifier(v) => Ok(v.serialized_len()),
            Self::ViewPriority(v) => Ok(v.serialized_len()),
        }
    }
}

const SCIF_FIXED_LEN: usize = U8_LEN * 4;
const MVIF_FIXED_LEN: usize = U8_LEN * 4;
const GROUP_ENTRY_GROUP_ID_BYTE: usize = 0;
const GROUP_ENTRY_PRIMARY_ID_BYTE: usize = 1;
const GROUP_ENTRY_FLAGS_BYTE: usize = 2;
const GROUP_ENTRY_DISTANCE_BYTE: usize = 3;
const GROUP_ENTRY_RESERVED_BITS: u32 = 3;
const MVIF_HIGH_RESERVED_BITS: u32 = 4;
const MVIF_LOW_RESERVED_BITS: u32 = 3;

fn parse_children(rest: &[u8]) -> Result<Vec<NaluGroupChild>> {
    let mut children = Vec::new();
    let mut at = 0usize;
    while at < rest.len() {
        let (item, consumed) = parse_box(&rest[at..])?;
        if consumed == 0 || consumed > rest.len() - at {
            return Err(Error::InvalidInput("scif/mvif child length"));
        }
        let _ = item;
        children.push(parse_group_child(&rest[at..at + consumed])?);
        at += consumed;
    }
    Ok(children)
}

fn children_len(children: &[NaluGroupChild]) -> Result<usize> {
    let mut total = 0usize;
    for c in children {
        total = total
            .checked_add(c.length()?)
            .ok_or(Error::InvalidInput("group children"))?;
    }
    Ok(total)
}

/// `scif`: ScalableGroupEntry (Annex B.2.11.2).
///
/// When `group_id == primary_group_id` the entry carries child boxes
/// (`tiri`, `svdr`, `svpr`, ...) typed in [`NaluGroupChild`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ScalableGroupEntry {
    /// `groupID`.
    pub group_id: u8,
    /// `primary_groupID`.
    pub primary_group_id: u8,
    /// `is_tier_IDR`.
    pub is_tier_idr: bool,
    /// `noInterLayerPredFlag`.
    pub no_inter_layer_pred_flag: bool,
    /// `useRefBasePicFlag`.
    pub use_ref_base_pic_flag: bool,
    /// `storeBaseRepFlag`.
    pub store_base_rep_flag: bool,
    /// `is_tl_switching_point`.
    pub is_tl_switching_point: bool,
    /// The three reserved bits, as read.
    pub reserved: u8,
    /// `tl_switching_distance`.
    pub tl_switching_distance: u8,
    /// Child boxes, present when `group_id == primary_group_id`.
    pub children: Vec<NaluGroupChild>,
}

impl ScalableGroupEntry {
    /// An entry with zero reserved bits and no children.
    #[must_use]
    pub const fn new(group_id: u8, primary_group_id: u8) -> Self {
        Self {
            group_id,
            primary_group_id,
            is_tier_idr: false,
            no_inter_layer_pred_flag: false,
            use_ref_base_pic_flag: false,
            store_base_rep_flag: false,
            is_tl_switching_point: false,
            reserved: 0,
            tl_switching_distance: 0,
            children: Vec::new(),
        }
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        self.body_len().unwrap_or(0)
    }

    pub(crate) fn body_len(&self) -> Result<usize> {
        if self.group_id == self.primary_group_id {
            Ok(SCIF_FIXED_LEN + children_len(&self.children)?)
        } else {
            Ok(SCIF_FIXED_LEN)
        }
    }

    /// Parse an `scif` entry body (B.2.11.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, SCIF_FIXED_LEN, "scif")?;
        let flags = &body[GROUP_ENTRY_FLAGS_BYTE..GROUP_ENTRY_FLAGS_BYTE + U8_LEN];
        let [idr, no_inter, ref_base, store_base, switching, reserved] = read_fields(
            flags,
            [
                FLAG_BITS,
                FLAG_BITS,
                FLAG_BITS,
                FLAG_BITS,
                FLAG_BITS,
                GROUP_ENTRY_RESERVED_BITS,
            ],
            "scif flags",
        )?;
        let entry = Self {
            group_id: body[GROUP_ENTRY_GROUP_ID_BYTE],
            primary_group_id: body[GROUP_ENTRY_PRIMARY_ID_BYTE],
            is_tier_idr: idr != 0,
            no_inter_layer_pred_flag: no_inter != 0,
            use_ref_base_pic_flag: ref_base != 0,
            store_base_rep_flag: store_base != 0,
            is_tl_switching_point: switching != 0,
            reserved: narrow8(reserved)?,
            tl_switching_distance: body[GROUP_ENTRY_DISTANCE_BYTE],
            children: Vec::new(),
        };
        if entry.group_id != entry.primary_group_id {
            if body.len() != SCIF_FIXED_LEN {
                return Err(Error::InvalidInput("scif non-primary entry has children"));
            }
            return Ok(entry);
        }
        let mut entry = entry;
        entry.children = parse_children(&body[SCIF_FIXED_LEN..])?;
        Ok(entry)
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len()?;
        need_out(buf, need, "ScalableGroupEntry")?;
        buf[GROUP_ENTRY_GROUP_ID_BYTE] = self.group_id;
        buf[GROUP_ENTRY_PRIMARY_ID_BYTE] = self.primary_group_id;
        write_fields(
            &mut buf[GROUP_ENTRY_FLAGS_BYTE..GROUP_ENTRY_FLAGS_BYTE + U8_LEN],
            &[
                (u64::from(self.is_tier_idr), FLAG_BITS),
                (u64::from(self.no_inter_layer_pred_flag), FLAG_BITS),
                (u64::from(self.use_ref_base_pic_flag), FLAG_BITS),
                (u64::from(self.store_base_rep_flag), FLAG_BITS),
                (u64::from(self.is_tl_switching_point), FLAG_BITS),
                (u64::from(self.reserved), GROUP_ENTRY_RESERVED_BITS),
            ],
            "scif flags",
        )?;
        buf[GROUP_ENTRY_DISTANCE_BYTE] = self.tl_switching_distance;
        if self.group_id != self.primary_group_id && !self.children.is_empty() {
            return Err(Error::InvalidInput(
                "scif non-primary entry cannot carry children",
            ));
        }
        let mut at = SCIF_FIXED_LEN;
        for c in &self.children {
            at += c.serialize_body(&mut buf[at..])?;
        }
        Ok(at)
    }
}

/// `mvif`: MultiviewGroupEntry (Annex B.2.11.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MultiviewGroupEntry {
    /// `groupID`.
    pub group_id: u8,
    /// `primary_groupID`.
    pub primary_group_id: u8,
    /// The four reserved bits before `is_tl_switching_point`, as read.
    pub reserved_high: u8,
    /// `is_tl_switching_point`.
    pub is_tl_switching_point: bool,
    /// The three reserved bits after `is_tl_switching_point`, as read.
    pub reserved_low: u8,
    /// `tl_switching_distance`.
    pub tl_switching_distance: u8,
    /// Child boxes, present when `group_id == primary_group_id`.
    pub children: Vec<NaluGroupChild>,
}

impl MultiviewGroupEntry {
    /// An entry with zero reserved bits and no children.
    #[must_use]
    pub const fn new(group_id: u8, primary_group_id: u8) -> Self {
        Self {
            group_id,
            primary_group_id,
            reserved_high: 0,
            is_tl_switching_point: false,
            reserved_low: 0,
            tl_switching_distance: 0,
            children: Vec::new(),
        }
    }

    /// Encoded size of the entry body.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        self.body_len().unwrap_or(0)
    }

    pub(crate) fn body_len(&self) -> Result<usize> {
        if self.group_id == self.primary_group_id {
            Ok(MVIF_FIXED_LEN + children_len(&self.children)?)
        } else {
            Ok(MVIF_FIXED_LEN)
        }
    }

    /// Parse an `mvif` entry body (B.2.11.3).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, MVIF_FIXED_LEN, "mvif")?;
        let [high, switching, low] = read_fields(
            &body[GROUP_ENTRY_FLAGS_BYTE..GROUP_ENTRY_FLAGS_BYTE + U8_LEN],
            [MVIF_HIGH_RESERVED_BITS, FLAG_BITS, MVIF_LOW_RESERVED_BITS],
            "mvif flags",
        )?;
        let entry = Self {
            group_id: body[GROUP_ENTRY_GROUP_ID_BYTE],
            primary_group_id: body[GROUP_ENTRY_PRIMARY_ID_BYTE],
            reserved_high: narrow8(high)?,
            is_tl_switching_point: switching != 0,
            reserved_low: narrow8(low)?,
            tl_switching_distance: body[GROUP_ENTRY_DISTANCE_BYTE],
            children: Vec::new(),
        };
        if entry.group_id != entry.primary_group_id {
            if body.len() != MVIF_FIXED_LEN {
                return Err(Error::InvalidInput("mvif non-primary entry has children"));
            }
            return Ok(entry);
        }
        let mut entry = entry;
        entry.children = parse_children(&body[MVIF_FIXED_LEN..])?;
        Ok(entry)
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len()?;
        need_out(buf, need, "MultiviewGroupEntry")?;
        buf[GROUP_ENTRY_GROUP_ID_BYTE] = self.group_id;
        buf[GROUP_ENTRY_PRIMARY_ID_BYTE] = self.primary_group_id;
        write_fields(
            &mut buf[GROUP_ENTRY_FLAGS_BYTE..GROUP_ENTRY_FLAGS_BYTE + U8_LEN],
            &[
                (u64::from(self.reserved_high), MVIF_HIGH_RESERVED_BITS),
                (u64::from(self.is_tl_switching_point), FLAG_BITS),
                (u64::from(self.reserved_low), MVIF_LOW_RESERVED_BITS),
            ],
            "mvif flags",
        )?;
        buf[GROUP_ENTRY_DISTANCE_BYTE] = self.tl_switching_distance;
        if self.group_id != self.primary_group_id && !self.children.is_empty() {
            return Err(Error::InvalidInput(
                "mvif non-primary entry cannot carry children",
            ));
        }
        let mut at = MVIF_FIXED_LEN;
        for c in &self.children {
            at += c.serialize_body(&mut buf[at..])?;
        }
        Ok(at)
    }
}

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

entry_impls!(
    AvcSubSequenceEntry,
    AvcLayerEntry,
    SyncSampleEntry,
    TemporalLayerEntry,
    TemporalSubLayerEntry,
    StepwiseTemporalLayerEntry,
    LhvcExternalBaseLayerInfo,
    NaluMapEntry,
    LayerInfoGroupEntry,
    ScalableNaluMapEntry,
    DecodeRetimingEntry,
    ViewPriorityEntry,
    ScalableGroupEntry,
    MultiviewGroupEntry,
);
