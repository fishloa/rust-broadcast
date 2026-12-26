//! Sample-group description entries of ISO/IEC 14496-12:2026, typed field by
//! field.
//!
//! Each entry is an `sgpd` description body (no length prefix and no box
//! header). Every type parses from its body bytes, writes back byte for byte,
//! carries its reserved bits as read and rejects bytes after the syntax, so a
//! body that is not the clause's layout stays [`super::SgpdEntry::Unknown`].
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`
//! clause 10.2.2.2 (RateShareEntry `rash`), 10.3.2 (AlternativeStartupEntry
//! `alst`), 10.4.2 (VisualRandomAccessEntry `rap `), 10.5.2
//! (TemporalLevelEntry `tele`), 10.6.2 (SAPEntry `sap `), 10.11.2
//! (VisualEdrapEntry `edrp`), 10.12.2 (EssentialDescriptionsHierarchyEntry
//! `esgh`) and 10.13.2 (T35SampleGroupEntry `it35`).

use alloc::vec::Vec;

use broadcast_core::bits::{BitError, BitReader, BitWriter};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// Width of a `u32` field.
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Width of a `u16` field.
const U16_LEN: usize = core::mem::size_of::<u16>();
/// Width of a four-character code.
const ESGH_TYPE_LEN: usize = 4;

const RAP_ENTRY_LEN: usize = 1;
const RAP_LEADING_SAMPLES_BITS: u32 = 7;

const TELE_ENTRY_LEN: usize = 1;
const TELE_RESERVED_BITS: u32 = 7;

const SAP_ENTRY_LEN: usize = 1;
const SAP_RESERVED_BITS: u32 = 3;
const SAP_TYPE_BITS: u32 = 4;

const EDRP_HEADER_LEN: usize = 1;
const EDRP_TYPE_BITS: u32 = 3;
const EDRP_COUNT_BITS: u32 = 3;
const EDRP_RESERVED_BITS: u32 = 2;
const EDRP_TYPE_MAX: u8 = (1 << EDRP_TYPE_BITS) - 1;
const EDRP_COUNT_MAX: usize = (1 << EDRP_COUNT_BITS) - 1;
/// One `ref_sap_or_edrap_idx_delta` entry.
const EDRP_DELTA_LEN: usize = U16_LEN;

const ALST_HEADER_LEN: usize = U16_LEN + U16_LEN;
/// One `sample_offset`.
const ALST_OFFSET_LEN: usize = U32_LEN;
/// One `(num_output_samples, num_total_samples)` pair.
const ALST_RATE_LEN: usize = U16_LEN + U16_LEN;

/// `operation_point_count` + `target_rate_share` for one operation point.
const RASH_SINGLE_LEN: usize = U16_LEN + U16_LEN;
/// One `(available_bitrate, target_rate_share)` point.
const RASH_POINT_LEN: usize = U32_LEN + U16_LEN;
/// `maximum_bitrate` + `minimum_bitrate` + `discard_priority`.
const RASH_TAIL_LEN: usize = U32_LEN + U32_LEN + 1;
/// `operation_point_count` of a single-operation-point entry; the field is
/// fixed 16 bits, so the literal occupies its 16-bit width.
const RASH_SINGLE_POINT_COUNT: u16 = 0x0001;

/// `num_groupings`.
const ESGH_COUNT_LEN: usize = U32_LEN;

const T35_HEADER_LEN: usize = 1;
const T35_RESERVED_BITS: u32 = 7;

fn bit_err(what: &'static str) -> impl Fn(BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

fn exact(body: &[u8], len: usize, what: &'static str) -> Result<()> {
    if body.len() != len {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

/// `rap `: VisualRandomAccessEntry (§10.4.2).
///
/// One byte holds `num_leading_samples_known` (1 bit) and
/// `num_leading_samples` (7 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VisualRandomAccessEntry {
    num_leading_samples_known: bool,
    num_leading_samples: u8,
}

impl VisualRandomAccessEntry {
    /// An entry with the two fields as stated.
    #[must_use]
    pub const fn new(num_leading_samples_known: bool, num_leading_samples: u8) -> Self {
        Self {
            num_leading_samples_known,
            num_leading_samples,
        }
    }

    /// `num_leading_samples_known`.
    #[must_use]
    pub const fn num_leading_samples_known(&self) -> bool {
        self.num_leading_samples_known
    }

    /// `num_leading_samples` (7 bits).
    #[must_use]
    pub const fn num_leading_samples(&self) -> u8 {
        self.num_leading_samples
    }

    /// The entry body length.
    #[must_use]
    pub const fn body_len(&self) -> usize {
        RAP_ENTRY_LEN
    }

    /// Parse a `rap ` entry body (§10.4.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, RAP_ENTRY_LEN, "rap ")?;
        let mut bits = BitReader::new(body);
        let known = bits
            .read_bool("rap num_leading_samples_known")
            .map_err(bit_err("rap num_leading_samples_known"))?;
        let count = bits
            .read_bits(RAP_LEADING_SAMPLES_BITS, "rap num_leading_samples")
            .map_err(bit_err("rap num_leading_samples"))?;
        Ok(Self {
            num_leading_samples_known: known,
            num_leading_samples: u8::try_from(count)
                .map_err(|_| Error::InvalidInput("rap values"))?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, RAP_ENTRY_LEN, "VisualRandomAccessEntry")?;
        let mut bits = BitWriter::new(&mut buf[..RAP_ENTRY_LEN]);
        bits.write_bool(
            self.num_leading_samples_known,
            "rap num_leading_samples_known",
        )
        .map_err(bit_err("rap num_leading_samples_known"))?;
        bits.write_bits(
            u64::from(self.num_leading_samples),
            RAP_LEADING_SAMPLES_BITS,
            "rap num_leading_samples",
        )
        .map_err(bit_err("rap num_leading_samples"))?;
        Ok(RAP_ENTRY_LEN)
    }
}

/// `tele`: TemporalLevelEntry (§10.5.2).
///
/// One byte holds `level_independently_decodable` (1 bit) and seven reserved
/// bits, kept as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TemporalLevelEntry {
    level_independently_decodable: bool,
    reserved: u8,
}

impl TemporalLevelEntry {
    /// An entry with zero reserved bits.
    #[must_use]
    pub const fn new(level_independently_decodable: bool) -> Self {
        Self {
            level_independently_decodable,
            reserved: 0,
        }
    }

    /// `level_independently_decodable`.
    #[must_use]
    pub const fn level_independently_decodable(&self) -> bool {
        self.level_independently_decodable
    }

    /// The seven reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Set the reserved bits as read.
    #[must_use]
    pub const fn with_reserved(mut self, reserved: u8) -> Self {
        self.reserved = reserved;
        self
    }

    /// The entry body length.
    #[must_use]
    pub const fn body_len(&self) -> usize {
        TELE_ENTRY_LEN
    }

    /// Parse a `tele` entry body (§10.5.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, TELE_ENTRY_LEN, "tele")?;
        let mut bits = BitReader::new(body);
        let decodable = bits
            .read_bool("tele level_independently_decodable")
            .map_err(bit_err("tele level_independently_decodable"))?;
        let reserved = bits
            .read_bits(TELE_RESERVED_BITS, "tele reserved")
            .map_err(bit_err("tele reserved"))?;
        Ok(Self {
            level_independently_decodable: decodable,
            reserved: u8::try_from(reserved).map_err(|_| Error::InvalidInput("tele reserved"))?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, TELE_ENTRY_LEN, "TemporalLevelEntry")?;
        let mut bits = BitWriter::new(&mut buf[..TELE_ENTRY_LEN]);
        bits.write_bool(
            self.level_independently_decodable,
            "tele level_independently_decodable",
        )
        .map_err(bit_err("tele level_independently_decodable"))?;
        bits.write_bits(
            u64::from(self.reserved),
            TELE_RESERVED_BITS,
            "tele reserved",
        )
        .map_err(bit_err("tele reserved"))?;
        Ok(TELE_ENTRY_LEN)
    }
}

/// `sap `: SAPEntry (§10.6.2).
///
/// One byte holds `dependent_flag` (1 bit), three reserved bits (kept as read)
/// and `SAP_type` (4 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SAPEntry {
    dependent_flag: bool,
    reserved: u8,
    sap_type: u8,
}

impl SAPEntry {
    /// An entry with zero reserved bits.
    #[must_use]
    pub const fn new(dependent_flag: bool, sap_type: u8) -> Self {
        Self {
            dependent_flag,
            reserved: 0,
            sap_type,
        }
    }

    /// `dependent_flag`.
    #[must_use]
    pub const fn dependent_flag(&self) -> bool {
        self.dependent_flag
    }

    /// The three reserved bits, as read (§10.6.3 allows every value).
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Set the reserved bits as read.
    #[must_use]
    pub const fn with_reserved(mut self, reserved: u8) -> Self {
        self.reserved = reserved;
        self
    }

    /// `SAP_type` (4 bits).
    #[must_use]
    pub const fn sap_type(&self) -> u8 {
        self.sap_type
    }

    /// The entry body length.
    #[must_use]
    pub const fn body_len(&self) -> usize {
        SAP_ENTRY_LEN
    }

    /// Parse a `sap ` entry body (§10.6.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        exact(body, SAP_ENTRY_LEN, "sap ")?;
        let mut bits = BitReader::new(body);
        let dependent = bits
            .read_bool("sap dependent_flag")
            .map_err(bit_err("sap dependent_flag"))?;
        let reserved = bits
            .read_bits(SAP_RESERVED_BITS, "sap reserved")
            .map_err(bit_err("sap reserved"))?;
        let sap_type = bits
            .read_bits(SAP_TYPE_BITS, "sap SAP_type")
            .map_err(bit_err("sap SAP_type"))?;
        Ok(Self {
            dependent_flag: dependent,
            reserved: u8::try_from(reserved).map_err(|_| Error::InvalidInput("sap reserved"))?,
            sap_type: u8::try_from(sap_type).map_err(|_| Error::InvalidInput("sap SAP_type"))?,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, SAP_ENTRY_LEN, "SAPEntry")?;
        let mut bits = BitWriter::new(&mut buf[..SAP_ENTRY_LEN]);
        bits.write_bool(self.dependent_flag, "sap dependent_flag")
            .map_err(bit_err("sap dependent_flag"))?;
        bits.write_bits(u64::from(self.reserved), SAP_RESERVED_BITS, "sap reserved")
            .map_err(bit_err("sap reserved"))?;
        bits.write_bits(u64::from(self.sap_type), SAP_TYPE_BITS, "sap SAP_type")
            .map_err(bit_err("sap SAP_type"))?;
        Ok(SAP_ENTRY_LEN)
    }
}

/// `edrp`: VisualEdrapEntry (§10.11.2).
///
/// One header byte holds `edrap_type` (3 bits),
/// `num_ref_sap_or_edrap_samples_minus1` (3 bits) and two reserved bits (kept
/// as read); it is followed by one `u16` delta for each of the
/// `num_ref_sap_or_edrap_samples_minus1 + 1` referenced samples.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EDrapEntry {
    edrap_type: u8,
    reserved: u8,
    ref_sap_or_edrap_idx_deltas: Vec<u16>,
}

impl EDrapEntry {
    /// An entry with zero reserved bits, one or more deltas (at most eight)
    /// and a `edrap_type` that fits its three bits.
    pub fn new(edrap_type: u8, ref_sap_or_edrap_idx_deltas: Vec<u16>) -> Option<Self> {
        let last = ref_sap_or_edrap_idx_deltas.len().checked_sub(1)?;
        if edrap_type > EDRP_TYPE_MAX || last > EDRP_COUNT_MAX {
            return None;
        }
        Some(Self {
            edrap_type,
            reserved: 0,
            ref_sap_or_edrap_idx_deltas,
        })
    }

    /// `edrap_type` (3 bits).
    #[must_use]
    pub const fn edrap_type(&self) -> u8 {
        self.edrap_type
    }

    /// The two reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Set the reserved bits as read.
    #[must_use]
    pub const fn with_reserved(mut self, reserved: u8) -> Self {
        self.reserved = reserved;
        self
    }

    /// `num_ref_sap_or_edrap_samples_minus1` (3 bits): one less than the
    /// number of deltas, or `None` when that does not fit three bits.
    #[must_use]
    pub fn num_ref_sap_or_edrap_samples_minus1(&self) -> Option<u8> {
        let last = self.ref_sap_or_edrap_idx_deltas.len().checked_sub(1)?;
        u8::try_from(last)
            .ok()
            .filter(|v| usize::from(*v) <= EDRP_COUNT_MAX)
    }

    /// `ref_sap_or_edrap_idx_delta[i]`.
    #[must_use]
    pub fn ref_sap_or_edrap_idx_deltas(&self) -> &[u16] {
        &self.ref_sap_or_edrap_idx_deltas
    }

    /// The entry body length.
    #[must_use]
    pub fn body_len(&self) -> usize {
        EDRP_HEADER_LEN + self.ref_sap_or_edrap_idx_deltas.len() * EDRP_DELTA_LEN
    }

    /// Parse an `edrp` entry body (§10.11.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, EDRP_HEADER_LEN, "edrp")?;
        let mut bits = BitReader::new(body);
        let edrap_type = bits
            .read_bits(EDRP_TYPE_BITS, "edrp edrap_type")
            .map_err(bit_err("edrp edrap_type"))?;
        let count = bits
            .read_bits(EDRP_COUNT_BITS, "edrp num_ref_sap_or_edrap_samples_minus1")
            .map_err(bit_err("edrp num_ref_sap_or_edrap_samples_minus1"))?;
        let reserved = bits
            .read_bits(EDRP_RESERVED_BITS, "edrp reserved")
            .map_err(bit_err("edrp reserved"))?;
        let count = usize::try_from(count).map_err(|_| Error::InvalidInput("edrp count"))? + 1;
        let need = EDRP_HEADER_LEN + count * EDRP_DELTA_LEN;
        exact(body, need, "edrp body length does not match its count")?;
        let mut reader = Reader::at(body, EDRP_HEADER_LEN);
        let mut deltas = Vec::with_capacity(count);
        for _ in 0..count {
            deltas.push(reader.u16("edrp ref_sap_or_edrap_idx_delta")?);
        }
        Ok(Self {
            edrap_type: u8::try_from(edrap_type).map_err(|_| Error::InvalidInput("edrp"))?,
            reserved: u8::try_from(reserved).map_err(|_| Error::InvalidInput("edrp"))?,
            ref_sap_or_edrap_idx_deltas: deltas,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "EDrapEntry")?;
        let count = self
            .num_ref_sap_or_edrap_samples_minus1()
            .ok_or(Error::InvalidInput(
                "edrp needs one to eight referenced samples",
            ))?;
        let mut bits = BitWriter::new(&mut buf[..EDRP_HEADER_LEN]);
        bits.write_bits(
            u64::from(self.edrap_type),
            EDRP_TYPE_BITS,
            "edrp edrap_type",
        )
        .map_err(bit_err("edrp edrap_type"))?;
        bits.write_bits(u64::from(count), EDRP_COUNT_BITS, "edrp count")
            .map_err(bit_err("edrp count"))?;
        bits.write_bits(
            u64::from(self.reserved),
            EDRP_RESERVED_BITS,
            "edrp reserved",
        )
        .map_err(bit_err("edrp reserved"))?;
        let mut writer = Writer::at(buf, EDRP_HEADER_LEN);
        for delta in &self.ref_sap_or_edrap_idx_deltas {
            writer.u16(*delta, "edrp ref_sap_or_edrap_idx_delta")?;
        }
        Ok(writer.position())
    }
}

/// One `(num_output_samples, num_total_samples)` piece of an [`AlstEntry`]
/// (§10.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlstSampleRate {
    num_output_samples: u16,
    num_total_samples: u16,
}

impl AlstSampleRate {
    /// One piece of constant sample output rate.
    #[must_use]
    pub const fn new(num_output_samples: u16, num_total_samples: u16) -> Self {
        Self {
            num_output_samples,
            num_total_samples,
        }
    }

    /// `num_output_samples`.
    #[must_use]
    pub const fn num_output_samples(&self) -> u16 {
        self.num_output_samples
    }

    /// `num_total_samples`.
    #[must_use]
    pub const fn num_total_samples(&self) -> u16 {
        self.num_total_samples
    }
}

/// `alst`: AlternativeStartupEntry (§10.3.2).
///
/// `roll_count` and `first_output_sample`, then `roll_count` `sample_offset`
/// values, then zero or more `(num_output_samples, num_total_samples)` pairs
/// to the end of the entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlstEntry {
    roll_count: u16,
    first_output_sample: u16,
    sample_offsets: Vec<u32>,
    sample_rates: Vec<AlstSampleRate>,
}

impl AlstEntry {
    /// An entry with the given offsets and rate pieces; `roll_count` is the
    /// number of offsets.
    pub fn new(
        first_output_sample: u16,
        sample_offsets: Vec<u32>,
        sample_rates: Vec<AlstSampleRate>,
    ) -> Option<Self> {
        let roll_count = u16::try_from(sample_offsets.len()).ok()?;
        Some(Self {
            roll_count,
            first_output_sample,
            sample_offsets,
            sample_rates,
        })
    }

    /// `roll_count`: the number of samples in the alternative startup sequence.
    #[must_use]
    pub const fn roll_count(&self) -> u16 {
        self.roll_count
    }

    /// `first_output_sample`.
    #[must_use]
    pub const fn first_output_sample(&self) -> u16 {
        self.first_output_sample
    }

    /// `sample_offset[i]`, in decoding order.
    #[must_use]
    pub fn sample_offsets(&self) -> &[u32] {
        &self.sample_offsets
    }

    /// The `(num_output_samples[j], num_total_samples[j])` pieces, in order.
    #[must_use]
    pub fn sample_rates(&self) -> &[AlstSampleRate] {
        &self.sample_rates
    }

    /// The entry body length.
    #[must_use]
    pub fn body_len(&self) -> usize {
        ALST_HEADER_LEN
            + self.sample_offsets.len() * ALST_OFFSET_LEN
            + self.sample_rates.len() * ALST_RATE_LEN
    }

    /// Parse an `alst` entry body (§10.3.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, ALST_HEADER_LEN, "alst")?;
        let mut reader = Reader::at(body, 0);
        let roll_count = reader.u16("alst roll_count")?;
        let first_output_sample = reader.u16("alst first_output_sample")?;
        let count = usize::from(roll_count);
        crate::box_support::check_entry_count(
            reader.remaining(),
            ALST_OFFSET_LEN,
            count,
            "alst sample_offset",
        )?;
        let mut sample_offsets = Vec::with_capacity(count);
        for _ in 0..count {
            sample_offsets.push(reader.u32("alst sample_offset")?);
        }
        let rest = reader.remaining();
        if !rest.is_multiple_of(ALST_RATE_LEN) {
            return Err(Error::InvalidInput(
                "alst sample rate list is not whole pairs",
            ));
        }
        let mut sample_rates = Vec::with_capacity(rest / ALST_RATE_LEN);
        while reader.remaining() > 0 {
            sample_rates.push(AlstSampleRate {
                num_output_samples: reader.u16("alst num_output_samples")?,
                num_total_samples: reader.u16("alst num_total_samples")?,
            });
        }
        Ok(Self {
            roll_count,
            first_output_sample,
            sample_offsets,
            sample_rates,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "AlstEntry")?;
        if usize::from(self.roll_count) != self.sample_offsets.len() {
            return Err(Error::InvalidInput(
                "alst roll_count differs from the sample_offset list",
            ));
        }
        let mut writer = Writer::new(buf);
        writer.u16(self.roll_count, "alst roll_count")?;
        writer.u16(self.first_output_sample, "alst first_output_sample")?;
        for offset in &self.sample_offsets {
            writer.u32(*offset, "alst sample_offset")?;
        }
        for rate in &self.sample_rates {
            writer.u16(rate.num_output_samples, "alst num_output_samples")?;
            writer.u16(rate.num_total_samples, "alst num_total_samples")?;
        }
        Ok(writer.position())
    }
}

/// One `(available_bitrate, target_rate_share)` operation point of a
/// multi-point [`RateShareEntry`] (§10.2.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RashOperationPoint {
    /// `available_bitrate`, in kilobits per second.
    pub available_bitrate: u32,
    /// `target_rate_share`, in per cent of the available bandwidth (0 = no
    /// preference given).
    pub target_rate_share: u16,
}

impl RashOperationPoint {
    /// One operation point at `available_bitrate` with `target_rate_share`.
    #[must_use]
    pub const fn new(available_bitrate: u32, target_rate_share: u16) -> Self {
        Self {
            available_bitrate,
            target_rate_share,
        }
    }
}

/// `rash`: RateShareEntry (§10.2.2.2).
///
/// With `operation_point_count == 1` one `target_rate_share` applies to every
/// bitrate (only `points` is empty); with more points, each listed point
/// gives its `available_bitrate` and `target_rate_share`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RateShareEntry {
    /// `operation_point_count`: nonzero.
    pub operation_point_count: u16,
    /// The `operation_point_count` `(available_bitrate, target_rate_share)`
    /// points, empty when `operation_point_count == 1`.
    pub points: Vec<RashOperationPoint>,
    /// `target_rate_share` of a single-point entry; absent otherwise.
    pub target_rate_share: Option<u16>,
    /// `maximum_bitrate`, in kilobits per second (0 = none).
    pub maximum_bitrate: u32,
    /// `minimum_bitrate`, in kilobits per second (0 = none).
    pub minimum_bitrate: u32,
    /// `discard_priority`.
    pub discard_priority: u8,
}

impl RateShareEntry {
    /// A single-operation-point entry with one `target_rate_share`.
    #[must_use]
    pub const fn single(
        target_rate_share: u16,
        maximum_bitrate: u32,
        minimum_bitrate: u32,
        discard_priority: u8,
    ) -> Self {
        Self {
            operation_point_count: RASH_SINGLE_POINT_COUNT,
            points: Vec::new(),
            target_rate_share: Some(target_rate_share),
            maximum_bitrate,
            minimum_bitrate,
            discard_priority,
        }
    }

    /// A multi-point entry; `operation_point_count` is the number of points.
    #[must_use]
    pub fn points(
        points: Vec<RashOperationPoint>,
        maximum_bitrate: u32,
        minimum_bitrate: u32,
        discard_priority: u8,
    ) -> Self {
        Self {
            operation_point_count: u16::try_from(points.len()).unwrap_or(u16::MAX),
            points,
            target_rate_share: None,
            maximum_bitrate,
            minimum_bitrate,
            discard_priority,
        }
    }

    /// The entry body length.
    #[must_use]
    pub fn body_len(&self) -> usize {
        U16_LEN
            + if self.operation_point_count == RASH_SINGLE_POINT_COUNT {
                U16_LEN
            } else {
                RASH_POINT_LEN * self.points.len()
            }
            + RASH_TAIL_LEN
    }

    /// Parse a `rash` entry body (§10.2.2.2). A zero point count or trailing
    /// bytes are refused.
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, RASH_SINGLE_LEN, "rash")?;
        let mut reader = Reader::at(body, 0);
        let operation_point_count = reader.u16("rash operation_point_count")?;
        if operation_point_count == 0 {
            return Err(Error::InvalidInput("rash operation_point_count is zero"));
        }
        let (target_rate_share, points) = if operation_point_count == RASH_SINGLE_POINT_COUNT {
            (Some(reader.u16("rash target_rate_share")?), Vec::new())
        } else {
            let count = usize::from(operation_point_count);
            crate::box_support::check_entry_count(
                reader.remaining(),
                RASH_POINT_LEN,
                count,
                "rash operation points",
            )?;
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push(RashOperationPoint {
                    available_bitrate: reader.u32("rash available_bitrate")?,
                    target_rate_share: reader.u16("rash target_rate_share")?,
                });
            }
            (None, points)
        };
        let maximum_bitrate = reader.u32("rash maximum_bitrate")?;
        let minimum_bitrate = reader.u32("rash minimum_bitrate")?;
        let discard_priority = reader.u8("rash discard_priority")?;
        if reader.remaining() != 0 {
            return Err(Error::InvalidInput("rash trailing bytes"));
        }
        Ok(Self {
            operation_point_count,
            points,
            target_rate_share,
            maximum_bitrate,
            minimum_bitrate,
            discard_priority,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "RateShareEntry")?;
        let mut writer = Writer::new(buf);
        writer.u16(self.operation_point_count, "rash operation_point_count")?;
        if self.operation_point_count == RASH_SINGLE_POINT_COUNT {
            let share = self.target_rate_share.ok_or(Error::InvalidInput(
                "rash with one operation point needs target_rate_share",
            ))?;
            writer.u16(share, "rash target_rate_share")?;
        } else {
            if usize::from(self.operation_point_count) != self.points.len() {
                return Err(Error::InvalidInput(
                    "rash operation_point_count differs from the point list",
                ));
            }
            for point in &self.points {
                writer.u32(point.available_bitrate, "rash available_bitrate")?;
                writer.u16(point.target_rate_share, "rash target_rate_share")?;
            }
        }
        writer.u32(self.maximum_bitrate, "rash maximum_bitrate")?;
        writer.u32(self.minimum_bitrate, "rash minimum_bitrate")?;
        writer.u8(self.discard_priority, "rash discard_priority")?;
        Ok(writer.position())
    }
}

/// `esgh`: EssentialDescriptionsHierarchyEntry (§10.12.2).
///
/// `num_groupings` and that many four-character codes, each a grouping type
/// or a transformation value in processing order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EssentialDescriptionsHierarchyEntry {
    num_groupings: u32,
    sample_group_description_types: Vec<[u8; ESGH_TYPE_LEN]>,
}

impl EssentialDescriptionsHierarchyEntry {
    /// An entry listing these codes; `num_groupings` is their count.
    #[must_use]
    pub fn new(sample_group_description_types: Vec<[u8; ESGH_TYPE_LEN]>) -> Self {
        Self {
            num_groupings: u32::try_from(sample_group_description_types.len()).unwrap_or(u32::MAX),
            sample_group_description_types,
        }
    }

    /// `num_groupings`: the number of listed codes.
    #[must_use]
    pub const fn num_groupings(&self) -> u32 {
        self.num_groupings
    }

    /// `sample_group_description_type[]`, in processing order.
    #[must_use]
    pub fn sample_group_description_types(&self) -> &[[u8; ESGH_TYPE_LEN]] {
        &self.sample_group_description_types
    }

    /// The entry body length.
    #[must_use]
    pub fn body_len(&self) -> usize {
        ESGH_COUNT_LEN + self.sample_group_description_types.len() * ESGH_TYPE_LEN
    }

    /// Parse an `esgh` entry body (§10.12.2).
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, ESGH_COUNT_LEN, "esgh")?;
        let mut reader = Reader::at(body, 0);
        let num_groupings = reader.u32("esgh num_groupings")?;
        let count =
            usize::try_from(num_groupings).map_err(|_| Error::InvalidInput("esgh count"))?;
        crate::box_support::check_entry_count(
            reader.remaining(),
            ESGH_TYPE_LEN,
            count,
            "esgh sample_group_description_type",
        )?;
        let mut types = Vec::with_capacity(count);
        for _ in 0..count {
            types.push(reader.fourcc("esgh sample_group_description_type")?);
        }
        if reader.remaining() != 0 {
            return Err(Error::InvalidInput("esgh trailing bytes"));
        }
        Ok(Self {
            num_groupings,
            sample_group_description_types: types,
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "EssentialDescriptionsHierarchyEntry")?;
        if usize::try_from(self.num_groupings).ok()
            != Some(self.sample_group_description_types.len())
        {
            return Err(Error::InvalidInput(
                "esgh num_groupings differs from the list",
            ));
        }
        let mut writer = Writer::new(buf);
        writer.u32(self.num_groupings, "esgh num_groupings")?;
        for code in &self.sample_group_description_types {
            writer.fourcc(*code, "esgh sample_group_description_type")?;
        }
        Ok(writer.position())
    }
}

/// `it35`: T35SampleGroupEntry (§10.13.2).
///
/// One byte holds `complete_message_flag` (1 bit) and seven reserved bits
/// (kept as read); the rest is `itu_t_t35_data`, which the standard leaves to
/// ITU-T T.35 and so is kept as bytes, first byte first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct T35SampleGroupEntry {
    complete_message_flag: bool,
    reserved: u8,
    itu_t_t35_data: Vec<u8>,
}

impl T35SampleGroupEntry {
    /// An entry with zero reserved bits.
    #[must_use]
    pub fn new(complete_message_flag: bool, itu_t_t35_data: Vec<u8>) -> Self {
        Self {
            complete_message_flag,
            reserved: 0,
            itu_t_t35_data,
        }
    }

    /// `complete_message_flag`.
    #[must_use]
    pub const fn complete_message_flag(&self) -> bool {
        self.complete_message_flag
    }

    /// The seven reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Set the reserved bits as read.
    #[must_use]
    pub const fn with_reserved(mut self, reserved: u8) -> Self {
        self.reserved = reserved;
        self
    }

    /// `itu_t_t35_data`.
    #[must_use]
    pub fn itu_t_t35_data(&self) -> &[u8] {
        &self.itu_t_t35_data
    }

    /// The entry body length.
    #[must_use]
    pub fn body_len(&self) -> usize {
        T35_HEADER_LEN + self.itu_t_t35_data.len()
    }

    /// Parse an `it35` entry body (§10.13.2). The data runs to the end of the
    /// entry and may be empty.
    pub fn parse(body: &[u8]) -> Result<Self> {
        need_in(body, T35_HEADER_LEN, "it35")?;
        let mut bits = BitReader::new(&body[..T35_HEADER_LEN]);
        let complete = bits
            .read_bool("it35 complete_message_flag")
            .map_err(bit_err("it35 complete_message_flag"))?;
        let reserved = bits
            .read_bits(T35_RESERVED_BITS, "it35 reserved")
            .map_err(bit_err("it35 reserved"))?;
        Ok(Self {
            complete_message_flag: complete,
            reserved: u8::try_from(reserved).map_err(|_| Error::InvalidInput("it35 reserved"))?,
            itu_t_t35_data: body[T35_HEADER_LEN..].to_vec(),
        })
    }

    /// Write the entry body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "T35SampleGroupEntry")?;
        let mut bits = BitWriter::new(&mut buf[..T35_HEADER_LEN]);
        bits.write_bool(self.complete_message_flag, "it35 complete_message_flag")
            .map_err(bit_err("it35 complete_message_flag"))?;
        bits.write_bits(u64::from(self.reserved), T35_RESERVED_BITS, "it35 reserved")
            .map_err(bit_err("it35 reserved"))?;
        buf[T35_HEADER_LEN..need].copy_from_slice(&self.itu_t_t35_data);
        Ok(need)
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
                    self.body_len()
                }
                fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                    <$ty>::serialize_into(self, buf)
                }
            }
        )*
    };
}

entry_impls!(
    VisualRandomAccessEntry,
    TemporalLevelEntry,
    SAPEntry,
    EDrapEntry,
    AlstEntry,
    RateShareEntry,
    EssentialDescriptionsHierarchyEntry,
    T35SampleGroupEntry,
);
