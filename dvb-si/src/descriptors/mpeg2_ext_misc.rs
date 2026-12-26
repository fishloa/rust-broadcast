//! MPEG-2 `Extension_descriptor` bodies — Rec. ITU-T H.222.0 (08/2023) |
//! ISO/IEC 13818-1:2023, `extension_descriptor_tag`:
//!
//! * 0x02 `ODUpdate_descriptor` — §2.6.92 (Table 2-109 selects
//!   `ObjectDescriptorUpdate()` of ISO/IEC 14496-1:2010 §7.2.5.5.2: a run of
//!   object descriptors, which `isobmff` types and this crate keeps as bytes).
//! * 0x04 `af_extensions_descriptor()` — §2.6.99, Table 2-116 (empty syntax).
//! * 0x07 `Green_extension_descriptor()` — §2.6.104, Table 2-120.
//! * 0x0F `Quality_extension_descriptor()` — §2.6.119, Table 2-128.
//! * 0x10 `Virtual_segmentation_descriptor()` — §2.6.120, Table 2-129 (semantics §2.6.121).
//! * 0x11 `timed_metadata_extension_descriptor()` — named in Tables 2-109/2-110;
//!   its structure is clause 8.2.3 of ISO/IEC 23001-13 (not held: opaque).
//! * 0x14 `JXS_video_descriptor()` — §2.6.127, Table 2-132.
//!
//! `Virtual_segmentation_descriptor` follows the text of §2.6.121: the 2-bit
//! `maximum_duration_length_minus_1` field holds `MDL - 1` ("Length, in bytes
//! (minus one)"), so `maximum_duration` is `MDL*8 + 5` bits with `MDL` equal to
//! the field plus one; with `timescale_flag == 0` the text infers `MDL = 0`
//! (field = -1) and `ticks_per_second = 1`, i.e. a bare 5-bit duration. TSDuck
//! 3.44 writes the field as `MDL` itself (one byte fewer) and so disagrees; the
//! divergence is pinned in `tests/it/h222_descriptors.rs` (against a real
//! `tstabcomp` output, `../fixtures/si/tsduck-h222-virtual-segmentation-pmt.*`).
//! Unlike ext 0x13 this is not a spec self-contradiction: the text is
//! determinate (`timescale_flag == 0` infers `MDL = 0` for `minus_1 = -1`), so
//! the TSDuck bytes are simply non-conforming.
//!
//! `if (descriptor_length > 1)` in Table 2-129: for the ext 0x10..0x13 syntax
//! tables this crate reads `descriptor_length` as the size of the body after
//! `extension_descriptor_tag`, the same convention Table 2-130 (ext 0x12) states
//! outright ("preceding header bytes excluded", `N1 = descriptor_length minus
//! 1`). Under it an empty body is "no fields" (accepted), a body of two or more
//! bytes carries the fields, and a body of exactly one byte is a size the syntax
//! does not define (the fields are absent yet a byte is present), so it is
//! rejected with a clear `Err` rather than guessed at. (Table 2-129 says nothing
//! explicit about the header bytes, so a reading where the length counts the
//! tag byte is conceivable; rejecting the one-byte case is the conservative
//! choice under either reading and is pinned by a test.)
//!
//! Syntax transcriptions: `private/specs-verified/dvb/dvb-si/descriptors/iso_13818_1/3f-extension-descriptor-bodies-*.md`.
//! Every `reserved` field is a typed field re-emitted verbatim (default: all
//! ones; `zero_bits` of the JPEG XS descriptor defaults to zero as the spec says).

use crate::bit_io::{BITS_PER_BYTE, BitReader, BitWriter, invalid};
use crate::error::Result;
use alloc::vec::Vec;
use broadcast_core::reserved::ReservedOnes;

/// Wire width of a 16-bit word.
const WORD_BITS: usize = u16::BITS as usize;
/// Wire width of a 32-bit double word.
const DWORD_BITS: usize = u32::BITS as usize;
/// Width of a `reserved(6)` run in reader terms.
const GREEN_RESERVED_READ_BITS: usize = GREEN_RESERVED_BITS as usize;
/// Width of a `reserved(4)` run in reader terms.
const VIRTUAL_SEGMENTATION_RESERVED_READ_BITS: usize = VIRTUAL_SEGMENTATION_RESERVED_BITS as usize;
/// Width of a `reserved(5)` run in reader terms.
const RESERVED_BEFORE_BOUNDARY_PID_READ_BITS: usize = RESERVED_BEFORE_BOUNDARY_PID_BITS as usize;
/// Width of a `reserved(3)` run in reader terms.
const RESERVED_AFTER_BOUNDARY_PID_READ_BITS: usize = RESERVED_AFTER_BOUNDARY_PID_BITS as usize;
/// Width of a `reserved(7)` run in reader terms.
const RESERVED_AFTER_VIDEO_RANGE_FLAG_READ_BITS: usize =
    RESERVED_AFTER_VIDEO_RANGE_FLAG_BITS as usize;
/// Width of the `num_*` variation counters (2 bits).
const NUM_VARIATIONS_BITS: usize = 2;
/// Width of `maximum_duration_length_minus_1` (2 bits).
const MAX_DURATION_LENGTH_BITS: usize = 2;
/// Width of `ticks_per_second` (21 bits).
const TICKS_PER_SECOND_BITS: usize = 21;
/// Width of `partition_id` (3 bits).
const PARTITION_ID_BITS: usize = 3;
/// Width of `SAP_type_max` (3 bits).
const SAP_TYPE_MAX_BITS: usize = 3;
/// Width of `boundary_PID` (13 bits).
const BOUNDARY_PID_BITS: usize = 13;
/// Number of colour primaries in the mastering-display block.
pub const COLOUR_PRIMARY_COUNT: usize = 6;

/// Width of the `reserved(6)` fields in `Green_extension_descriptor`.
pub const GREEN_RESERVED_BITS: u32 = 6;
/// Width of the `reserved(7)` field.
pub const RESERVED_AFTER_VIDEO_RANGE_FLAG_BITS: u32 = 7;
/// `buffer_model_type`: "only 2 is allowed" (Table 2-132).
const JXS_BUFFER_MODEL_TYPE: u8 = 2;

/// `ObjectDescriptorUpdate()` carried by `ODUpdate_descriptor` (ext 0x02).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OdUpdate {
    /// The `ObjectDescriptorUpdate()` command bytes, ISO/IEC 14496-1 §7.2.5.5.2
    /// (kept as bytes, see the module documentation).
    pub object_descriptor_update: Vec<u8>,
}

impl OdUpdate {
    /// Build from the `ObjectDescriptorUpdate()` command bytes.
    #[must_use]
    pub fn new(object_descriptor_update: Vec<u8>) -> Self {
        Self {
            object_descriptor_update,
        }
    }
}

/// `timed_metadata_extension_descriptor()` (ext 0x11).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TimedMetadataExtension {
    /// The descriptor body, ISO/IEC 23001-13 clause 8.2.3 (opaque: not held).
    pub data: Vec<u8>,
}

impl TimedMetadataExtension {
    /// Build from the opaque descriptor body.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }
}

/// `af_extensions_descriptor()` (ext 0x04): the syntax is empty (Table 2-116).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AfExtensions {
    /// Bytes after the (empty) syntax, preserved verbatim.
    pub trailing: Vec<u8>,
}

/// `Green_extension_descriptor()` (ext 0x07) — Table 2-120.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GreenExtension {
    /// `constant_backlight_voltage_time_interval[i]` (16 bits each; the count
    /// `num_constant_backlight_voltage_time_intervals` is 2 bits, so at most 3).
    pub constant_backlight_voltage_time_intervals: Vec<u16>,
    /// `reserved(6)` after the first count, default `0x3F`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_a: ReservedOnes<GREEN_RESERVED_BITS>,
    /// `max_variation[j]` (16 bits each; at most 3).
    pub max_variations: Vec<u16>,
    /// `reserved(6)` after the second count, default `0x3F`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_b: ReservedOnes<GREEN_RESERVED_BITS>,
    /// Bytes after the syntax, preserved verbatim.
    pub trailing: Vec<u8>,
}

impl GreenExtension {
    /// Build with the spec `reserved` fill and no trailing bytes.
    #[must_use]
    pub fn new(
        constant_backlight_voltage_time_intervals: Vec<u16>,
        max_variations: Vec<u16>,
    ) -> Self {
        Self {
            constant_backlight_voltage_time_intervals,
            reserved_a: ReservedOnes::FILL,
            max_variations,
            reserved_b: ReservedOnes::FILL,
            trailing: Vec::new(),
        }
    }

    pub(crate) fn parse_body(body: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(body, "GreenExtension");
        let n1 = r.bits(NUM_VARIATIONS_BITS)?;
        let reserved_a = ReservedOnes::from_bits(u64::from(r.u8(GREEN_RESERVED_READ_BITS)?));
        let mut intervals = Vec::new();
        for _ in 0..n1 {
            intervals.push(r.u16(WORD_BITS)?);
        }
        let n2 = r.bits(NUM_VARIATIONS_BITS)?;
        let reserved_b = ReservedOnes::from_bits(u64::from(r.u8(GREEN_RESERVED_READ_BITS)?));
        let mut max_variations = Vec::new();
        for _ in 0..n2 {
            max_variations.push(r.u16(WORD_BITS)?);
        }
        Ok(Self {
            constant_backlight_voltage_time_intervals: intervals,
            reserved_a,
            max_variations,
            reserved_b,
            trailing: r.rest()?.to_vec(),
        })
    }

    pub(crate) fn write_body(&self) -> Result<Vec<u8>> {
        let mut w = BitWriter::new();
        w.put(
            self.constant_backlight_voltage_time_intervals.len() as u64,
            NUM_VARIATIONS_BITS,
            "num_constant_backlight_voltage_time_intervals",
        )?;
        w.put(self.reserved_a.get(), GREEN_RESERVED_READ_BITS, "reserved")?;
        for v in &self.constant_backlight_voltage_time_intervals {
            w.put(
                u64::from(*v),
                WORD_BITS,
                "constant_backlight_voltage_time_interval",
            )?;
        }
        w.put(
            self.max_variations.len() as u64,
            NUM_VARIATIONS_BITS,
            "num_max_variations",
        )?;
        w.put(self.reserved_b.get(), GREEN_RESERVED_READ_BITS, "reserved")?;
        for v in &self.max_variations {
            w.put(u64::from(*v), WORD_BITS, "max_variation")?;
        }
        w.bytes(&self.trailing)?;
        Ok(w.into_vec())
    }
}

/// `Quality_extension_descriptor()` (ext 0x0F) — Table 2-128.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct QualityExtension {
    /// `field_size_bytes`: constant byte size of a metric value in each Quality
    /// Access Unit.
    pub field_size_bytes: u8,
    /// `metric_code[i]` (32 bits each, ISO/IEC 23001-10 §4.2 / §4.3; the
    /// registry is not vendored so the codes stay numeric).
    pub metric_codes: Vec<u32>,
    /// Bytes after the syntax, preserved verbatim.
    pub trailing: Vec<u8>,
}

impl QualityExtension {
    /// Build with no trailing bytes.
    #[must_use]
    pub fn new(field_size_bytes: u8, metric_codes: Vec<u32>) -> Self {
        Self {
            field_size_bytes,
            metric_codes,
            trailing: Vec::new(),
        }
    }

    pub(crate) fn parse_body(body: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(body, "QualityExtension");
        let field_size_bytes = r.u8(BITS_PER_BYTE)?;
        let n = r.bits(BITS_PER_BYTE)?;
        let mut metric_codes = Vec::new();
        for _ in 0..n {
            metric_codes.push(r.bits(DWORD_BITS)?);
        }
        Ok(Self {
            field_size_bytes,
            metric_codes,
            trailing: r.rest()?.to_vec(),
        })
    }

    pub(crate) fn write_body(&self) -> Result<Vec<u8>> {
        let mut w = BitWriter::new();
        w.put(
            u64::from(self.field_size_bytes),
            BITS_PER_BYTE,
            "field_size_bytes",
        )?;
        w.put(
            self.metric_codes.len() as u64,
            BITS_PER_BYTE,
            "metric_count",
        )?;
        for c in &self.metric_codes {
            w.put(u64::from(*c), DWORD_BITS, "metric_code")?;
        }
        w.bytes(&self.trailing)?;
        Ok(w.into_vec())
    }
}

// ───────────────────────── 0x10 Virtual_segmentation_descriptor ─────────────

/// Width of the `reserved(5)` field.
const RESERVED_BEFORE_BOUNDARY_PID_BITS: u32 = 5;
/// Width of the `reserved(3)` field.
const RESERVED_AFTER_BOUNDARY_PID_BITS: u32 = 3;
/// Width of the `reserved(4)` field.
pub const VIRTUAL_SEGMENTATION_RESERVED_BITS: u32 = 4;
/// Bits of `maximum_duration` before the `MDL * 8` extension (Table 2-129).
const MAX_DURATION_BASE_BITS: usize = 5;
/// Width of `num_partitions` (3 bits).
const NUM_PARTITIONS_BITS: usize = 3;

/// The `timescale_flag == 1` block of the virtual segmentation descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VirtualSegmentationTimescale {
    /// `ticks_per_second` (21 bits): precision of `maximum_duration`.
    pub ticks_per_second: u32,
    /// `maximum_duration_length_minus_1` (2 bits): the length, in bytes minus
    /// one, of the `maximum_duration` extension (so `MDL` = this + 1).
    pub maximum_duration_length_minus_1: u8,
    /// `reserved(1)`, default 1.
    pub reserved: bool,
}

impl VirtualSegmentationTimescale {
    /// Build with the spec `reserved` fill.
    #[must_use]
    pub const fn new(ticks_per_second: u32, maximum_duration_length_minus_1: u8) -> Self {
        Self {
            ticks_per_second,
            maximum_duration_length_minus_1,
            reserved: true,
        }
    }

    /// `MDL`: the extra bytes of `maximum_duration`
    /// (`maximum_duration_length_minus_1 + 1`, §2.6.121).
    #[must_use]
    pub const fn mdl(&self) -> usize {
        self.maximum_duration_length_minus_1 as usize + 1
    }
}

/// How a partition's boundaries are signalled (`explicit_boundary_flag`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VirtualSegmentationBoundary {
    /// `explicit_boundary_flag == 0`: a dependent stream; boundary data is on
    /// the reference partition carried on `boundary_pid`.
    Reference {
        /// `reserved(5)`, default all ones.
        reserved_before: ReservedOnes<RESERVED_BEFORE_BOUNDARY_PID_BITS>,
        /// `boundary_PID` (13 bits).
        boundary_pid: u16,
        /// `reserved(3)`, default all ones.
        reserved_after: ReservedOnes<RESERVED_AFTER_BOUNDARY_PID_BITS>,
    },
    /// `explicit_boundary_flag == 1`: this PID carries the boundary
    /// descriptors; `maximum_duration` is `MDL*8 + 5` bits in
    /// `ticks_per_second` units (0 = unlimited).
    Explicit {
        /// `maximum_duration`.
        maximum_duration: u64,
    },
}

impl VirtualSegmentationBoundary {
    /// Spec label for the `explicit_boundary_flag` branch.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Reference { .. } => "reference partition (explicit_boundary_flag 0)",
            Self::Explicit { .. } => "explicit boundary (explicit_boundary_flag 1)",
        }
    }

    /// A reference (`explicit_boundary_flag == 0`) boundary with the spec
    /// `reserved` fills.
    #[must_use]
    pub const fn reference(boundary_pid: u16) -> Self {
        Self::Reference {
            reserved_before: ReservedOnes::FILL,
            boundary_pid,
            reserved_after: ReservedOnes::FILL,
        }
    }
}

broadcast_core::impl_spec_display!(VirtualSegmentationBoundary);

/// One partition of the virtual segmentation descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VirtualSegmentationPartition {
    /// `partition_id` (3 bits).
    pub partition_id: u8,
    /// `reserved(4)`, default all ones.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<VIRTUAL_SEGMENTATION_RESERVED_BITS>,
    /// `SAP_type_max` (3 bits): 0 means any SAP type may appear.
    pub sap_type_max: u8,
    /// Boundary signalling (`explicit_boundary_flag` and what it selects).
    pub boundary: VirtualSegmentationBoundary,
}

impl VirtualSegmentationPartition {
    /// Build with the spec `reserved` fill.
    #[must_use]
    pub const fn new(
        partition_id: u8,
        sap_type_max: u8,
        boundary: VirtualSegmentationBoundary,
    ) -> Self {
        Self {
            partition_id,
            reserved: ReservedOnes::FILL,
            sap_type_max,
            boundary,
        }
    }
}

/// The part of the descriptor present when `descriptor_length > 1`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VirtualSegmentationConfig {
    /// `reserved(4)` after `timescale_flag`, default all ones.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<VIRTUAL_SEGMENTATION_RESERVED_BITS>,
    /// The timescale block (`timescale_flag == 1`); `None` infers
    /// `ticks_per_second = 1` and `MDL = 0` (a 5-bit `maximum_duration`).
    pub timescale: Option<VirtualSegmentationTimescale>,
    /// The partitions (`num_partitions` of them, at most 7).
    pub partitions: Vec<VirtualSegmentationPartition>,
}

impl VirtualSegmentationConfig {
    /// Build with the spec `reserved` fill.
    #[must_use]
    pub fn new(
        timescale: Option<VirtualSegmentationTimescale>,
        partitions: Vec<VirtualSegmentationPartition>,
    ) -> Self {
        Self {
            reserved: ReservedOnes::FILL,
            timescale,
            partitions,
        }
    }

    /// `maximum_duration` width in bits: `MDL*8 + 5` (`MDL` = 0 without timescale).
    fn duration_bits(&self) -> usize {
        self.timescale.map_or(0, |t| t.mdl()) * BITS_PER_BYTE + MAX_DURATION_BASE_BITS
    }
}

/// `Virtual_segmentation_descriptor()` (ext 0x10) — Table 2-129, §2.6.121.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VirtualSegmentation {
    /// The body when longer than one byte (`if (descriptor_length > 1)`);
    /// `None` for an empty body. A body of exactly one byte is outside the
    /// syntax and is rejected.
    pub config: Option<VirtualSegmentationConfig>,
    /// Bytes after the last partition, preserved verbatim.
    pub trailing: Vec<u8>,
}

impl VirtualSegmentation {
    /// Build with no trailing bytes.
    #[must_use]
    pub fn new(config: Option<VirtualSegmentationConfig>) -> Self {
        Self {
            config,
            trailing: Vec::new(),
        }
    }

    pub(crate) fn parse_body(body: &[u8]) -> Result<Self> {
        if body.is_empty() {
            return Ok(Self::new(None));
        }
        if body.len() == 1 {
            return Err(invalid(
                super::mpeg2_extension::TAG,
                "Virtual_segmentation_descriptor body of one byte: Table 2-129 defines fields only when descriptor_length > 1",
            ));
        }
        let mut r = BitReader::new(body, "VirtualSegmentation");
        let num_partitions = r.bits(NUM_PARTITIONS_BITS)?;
        let timescale_flag = r.flag()?;
        let reserved =
            ReservedOnes::from_bits(u64::from(r.u8(VIRTUAL_SEGMENTATION_RESERVED_READ_BITS)?));
        let timescale = if timescale_flag {
            Some(VirtualSegmentationTimescale {
                ticks_per_second: r.bits(TICKS_PER_SECOND_BITS)?,
                maximum_duration_length_minus_1: r.u8(MAX_DURATION_LENGTH_BITS)?,
                reserved: r.flag()?,
            })
        } else {
            None
        };
        let mut cfg = VirtualSegmentationConfig {
            reserved,
            timescale,
            partitions: Vec::new(),
        };
        let duration_bits = cfg.duration_bits();
        for _ in 0..num_partitions {
            let explicit = r.flag()?;
            let partition_id = r.u8(PARTITION_ID_BITS)?;
            let reserved =
                ReservedOnes::from_bits(u64::from(r.u8(VIRTUAL_SEGMENTATION_RESERVED_READ_BITS)?));
            let sap_type_max = r.u8(SAP_TYPE_MAX_BITS)?;
            let boundary = if explicit {
                VirtualSegmentationBoundary::Explicit {
                    maximum_duration: r.bits64(duration_bits)?,
                }
            } else {
                VirtualSegmentationBoundary::Reference {
                    reserved_before: ReservedOnes::from_bits(u64::from(
                        r.u8(RESERVED_BEFORE_BOUNDARY_PID_READ_BITS)?,
                    )),
                    boundary_pid: r.u16(BOUNDARY_PID_BITS)?,
                    reserved_after: ReservedOnes::from_bits(u64::from(
                        r.u8(RESERVED_AFTER_BOUNDARY_PID_READ_BITS)?,
                    )),
                }
            };
            cfg.partitions.push(VirtualSegmentationPartition {
                partition_id,
                reserved,
                sap_type_max,
                boundary,
            });
        }
        Ok(Self {
            config: Some(cfg),
            trailing: r.rest()?.to_vec(),
        })
    }

    pub(crate) fn write_body(&self) -> Result<Vec<u8>> {
        let mut w = BitWriter::new();
        if let Some(cfg) = &self.config {
            w.put(
                cfg.partitions.len() as u64,
                NUM_PARTITIONS_BITS,
                "num_partitions",
            )?;
            w.flag(cfg.timescale.is_some(), "timescale_flag")?;
            w.put(
                cfg.reserved.get(),
                VIRTUAL_SEGMENTATION_RESERVED_READ_BITS,
                "reserved",
            )?;
            if let Some(t) = &cfg.timescale {
                w.put(
                    u64::from(t.ticks_per_second),
                    TICKS_PER_SECOND_BITS,
                    "ticks_per_second",
                )?;
                w.put(
                    u64::from(t.maximum_duration_length_minus_1),
                    MAX_DURATION_LENGTH_BITS,
                    "maximum_duration_length_minus_1",
                )?;
                w.flag(t.reserved, "reserved")?;
            }
            let duration_bits = cfg.duration_bits();
            for p in &cfg.partitions {
                w.flag(
                    matches!(p.boundary, VirtualSegmentationBoundary::Explicit { .. }),
                    "explicit_boundary_flag",
                )?;
                w.put(u64::from(p.partition_id), PARTITION_ID_BITS, "partition_id")?;
                w.put(
                    p.reserved.get(),
                    VIRTUAL_SEGMENTATION_RESERVED_READ_BITS,
                    "reserved",
                )?;
                w.put(u64::from(p.sap_type_max), SAP_TYPE_MAX_BITS, "SAP_type_max")?;
                match p.boundary {
                    VirtualSegmentationBoundary::Reference {
                        reserved_before,
                        boundary_pid,
                        reserved_after,
                    } => {
                        w.put(
                            reserved_before.get(),
                            RESERVED_BEFORE_BOUNDARY_PID_READ_BITS,
                            "reserved",
                        )?;
                        w.put(u64::from(boundary_pid), BOUNDARY_PID_BITS, "boundary_PID")?;
                        w.put(
                            reserved_after.get(),
                            RESERVED_AFTER_BOUNDARY_PID_READ_BITS,
                            "reserved",
                        )?;
                    }
                    VirtualSegmentationBoundary::Explicit { maximum_duration } => {
                        w.put(maximum_duration, duration_bits, "maximum_duration")?;
                    }
                }
            }
        } else if !self.trailing.is_empty() {
            return Err(invalid(
                super::mpeg2_extension::TAG,
                "Virtual_segmentation_descriptor trailing bytes need a config (an empty body has none)",
            ));
        }
        w.bytes(&self.trailing)?;
        let out = w.into_vec();
        if out.len() == 1 {
            return Err(invalid(
                super::mpeg2_extension::TAG,
                "Virtual_segmentation_descriptor body of one byte is outside Table 2-129",
            ));
        }
        Ok(out)
    }
}

/// Mastering-display block of the JPEG XS descriptor (`mdm_flag == '1'`):
/// SMPTE ST 2086 chromaticities / luminance and CTA-861 content light levels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct JxsMasteringDisplay {
    /// `X_c0, Y_c0, X_c1, Y_c1, X_c2, Y_c2` (increments of 0.00002).
    pub primaries: [u16; COLOUR_PRIMARY_COUNT],
    /// `X_wp`.
    pub white_point_x: u16,
    /// `Y_wp`.
    pub white_point_y: u16,
    /// `L_max` (units of 0.0001 cd/m²).
    pub l_max: u32,
    /// `L_min` (units of 0.0001 cd/m²).
    pub l_min: u32,
    /// `MaxCLL` (cd/m²).
    pub max_cll: u16,
    /// `MaxFALL` (cd/m²).
    pub max_fall: u16,
}

impl JxsMasteringDisplay {
    /// Build from every field of the block (all are spec values, no reserved bits).
    #[must_use]
    pub fn new(
        primaries: [u16; COLOUR_PRIMARY_COUNT],
        white_point_x: u16,
        white_point_y: u16,
        l_max: u32,
        l_min: u32,
        max_cll: u16,
        max_fall: u16,
    ) -> Self {
        Self {
            primaries,
            white_point_x,
            white_point_y,
            l_max,
            l_min,
            max_cll,
            max_fall,
        }
    }
}

/// `JXS_video_descriptor()` (ext 0x14) — Table 2-132.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct JxsVideo {
    /// `descriptor_version` (shall be 0).
    pub descriptor_version: u8,
    /// `horizontal_size` (`Wf`, ISO/IEC 21122-1).
    pub horizontal_size: u16,
    /// `vertical_size` (`Hf`).
    pub vertical_size: u16,
    /// `brat` — maximum bit rate in Mbit/s (ISO/IEC 21122-3).
    pub brat: u32,
    /// `frat` — frame rate and interlace flag (ISO/IEC 21122-3 coding).
    pub frat: u32,
    /// `schar` — sample characteristics (ISO/IEC 21122-3 coding).
    pub schar: u16,
    /// `Ppih` — profile (ISO/IEC 21122-2).
    pub ppih: u16,
    /// `Plev` — level and sublevel (ISO/IEC 21122-2).
    pub plev: u16,
    /// `max_buffer_size` (Mbytes).
    pub max_buffer_size: u32,
    /// `buffer_model_type` (only 2 is allowed).
    pub buffer_model_type: u8,
    /// `colour_primaries` (ISO/IEC 23091-2).
    pub colour_primaries: u8,
    /// `transfer_characteristics` (ISO/IEC 23091-2).
    pub transfer_characteristics: u8,
    /// `matrix_coefficients` (ISO/IEC 23091-2).
    pub matrix_coefficients: u8,
    /// `video_full_range_flag`.
    pub video_full_range_flag: bool,
    /// `reserved(7)` after `video_full_range_flag`, default `0x7F`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<RESERVED_AFTER_VIDEO_RANGE_FLAG_BITS>,
    /// `still_mode`.
    pub still_mode: bool,
    /// `zero_bits(6)`: "shall be all set to '0'"; re-emitted verbatim, default 0.
    pub zero_bits: u8,
    /// The mastering-display block, present iff `mdm_flag == '1'`.
    pub mastering_display: Option<JxsMasteringDisplay>,
    /// `private_data_byte`s.
    pub private_data: Vec<u8>,
}

impl JxsVideo {
    /// Build with the spec fills: `descriptor_version` 0, `buffer_model_type` 2
    /// (the only allowed value), `video_full_range_flag` and `still_mode` clear,
    /// `reserved(7)` all ones, `zero_bits` zero, no mastering display, no private
    /// data. Set the remaining public fields directly to override.
    #[must_use]
    pub fn new(
        horizontal_size: u16,
        vertical_size: u16,
        brat: u32,
        frat: u32,
        schar: u16,
        ppih: u16,
        plev: u16,
        max_buffer_size: u32,
        colour_primaries: u8,
        transfer_characteristics: u8,
        matrix_coefficients: u8,
    ) -> Self {
        Self {
            descriptor_version: 0,
            horizontal_size,
            vertical_size,
            brat,
            frat,
            schar,
            ppih,
            plev,
            max_buffer_size,
            buffer_model_type: JXS_BUFFER_MODEL_TYPE,
            colour_primaries,
            transfer_characteristics,
            matrix_coefficients,
            video_full_range_flag: false,
            reserved: ReservedOnes::FILL,
            still_mode: false,
            zero_bits: 0,
            mastering_display: None,
            private_data: Vec::new(),
        }
    }

    pub(crate) fn parse_body(body: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(body, "JxsVideo");
        let descriptor_version = r.u8(BITS_PER_BYTE)?;
        let horizontal_size = r.u16(WORD_BITS)?;
        let vertical_size = r.u16(WORD_BITS)?;
        let brat = r.bits(DWORD_BITS)?;
        let frat = r.bits(DWORD_BITS)?;
        let schar = r.u16(WORD_BITS)?;
        let ppih = r.u16(WORD_BITS)?;
        let plev = r.u16(WORD_BITS)?;
        let max_buffer_size = r.bits(DWORD_BITS)?;
        let buffer_model_type = r.u8(BITS_PER_BYTE)?;
        let colour_primaries = r.u8(BITS_PER_BYTE)?;
        let transfer_characteristics = r.u8(BITS_PER_BYTE)?;
        let matrix_coefficients = r.u8(BITS_PER_BYTE)?;
        let video_full_range_flag = r.flag()?;
        let reserved =
            ReservedOnes::from_bits(u64::from(r.u8(RESERVED_AFTER_VIDEO_RANGE_FLAG_READ_BITS)?));
        let still_mode = r.flag()?;
        let mdm_flag = r.flag()?;
        let zero_bits = r.u8(GREEN_RESERVED_READ_BITS)?;
        let mastering_display = if mdm_flag {
            let mut primaries = [0u16; COLOUR_PRIMARY_COUNT];
            for p in &mut primaries {
                *p = r.u16(WORD_BITS)?;
            }
            Some(JxsMasteringDisplay {
                primaries,
                white_point_x: r.u16(WORD_BITS)?,
                white_point_y: r.u16(WORD_BITS)?,
                l_max: r.bits(DWORD_BITS)?,
                l_min: r.bits(DWORD_BITS)?,
                max_cll: r.u16(WORD_BITS)?,
                max_fall: r.u16(WORD_BITS)?,
            })
        } else {
            None
        };
        Ok(Self {
            descriptor_version,
            horizontal_size,
            vertical_size,
            brat,
            frat,
            schar,
            ppih,
            plev,
            max_buffer_size,
            buffer_model_type,
            colour_primaries,
            transfer_characteristics,
            matrix_coefficients,
            video_full_range_flag,
            reserved,
            still_mode,
            zero_bits,
            mastering_display,
            private_data: r.rest()?.to_vec(),
        })
    }

    pub(crate) fn write_body(&self) -> Result<Vec<u8>> {
        let mut w = BitWriter::new();
        w.put(
            u64::from(self.descriptor_version),
            BITS_PER_BYTE,
            "descriptor_version",
        )?;
        w.put(
            u64::from(self.horizontal_size),
            WORD_BITS,
            "horizontal_size",
        )?;
        w.put(u64::from(self.vertical_size), WORD_BITS, "vertical_size")?;
        w.put(u64::from(self.brat), DWORD_BITS, "brat")?;
        w.put(u64::from(self.frat), DWORD_BITS, "frat")?;
        w.put(u64::from(self.schar), WORD_BITS, "schar")?;
        w.put(u64::from(self.ppih), WORD_BITS, "Ppih")?;
        w.put(u64::from(self.plev), WORD_BITS, "Plev")?;
        w.put(
            u64::from(self.max_buffer_size),
            DWORD_BITS,
            "max_buffer_size",
        )?;
        w.put(
            u64::from(self.buffer_model_type),
            BITS_PER_BYTE,
            "buffer_model_type",
        )?;
        w.put(
            u64::from(self.colour_primaries),
            BITS_PER_BYTE,
            "colour_primaries",
        )?;
        w.put(
            u64::from(self.transfer_characteristics),
            BITS_PER_BYTE,
            "transfer_characteristics",
        )?;
        w.put(
            u64::from(self.matrix_coefficients),
            BITS_PER_BYTE,
            "matrix_coefficients",
        )?;
        w.flag(self.video_full_range_flag, "video_full_range_flag")?;
        w.put(
            self.reserved.get(),
            RESERVED_AFTER_VIDEO_RANGE_FLAG_READ_BITS,
            "reserved",
        )?;
        w.flag(self.still_mode, "still_mode")?;
        w.flag(self.mastering_display.is_some(), "mdm_flag")?;
        w.put(
            u64::from(self.zero_bits),
            GREEN_RESERVED_READ_BITS,
            "zero_bits",
        )?;
        if let Some(m) = &self.mastering_display {
            for p in &m.primaries {
                w.put(u64::from(*p), WORD_BITS, "X_c/Y_c")?;
            }
            w.put(u64::from(m.white_point_x), WORD_BITS, "X_wp")?;
            w.put(u64::from(m.white_point_y), WORD_BITS, "Y_wp")?;
            w.put(u64::from(m.l_max), DWORD_BITS, "L_max")?;
            w.put(u64::from(m.l_min), DWORD_BITS, "L_min")?;
            w.put(u64::from(m.max_cll), WORD_BITS, "MaxCLL")?;
            w.put(u64::from(m.max_fall), WORD_BITS, "MaxFALL")?;
        }
        w.bytes(&self.private_data)?;
        Ok(w.into_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // ── Table 2-129 spec vectors (hand-built; bit layout in each comment) ──

    #[test]
    fn virtual_segmentation_mdl_2() {
        // num_partitions=010 timescale_flag=1 reserved=1111            -> 5F
        // ticks_per_second=100 (21b) field=01 (MDL=2) reserved=1       -> 00 03 23
        // p0: explicit=1 id=001 res=1111                               -> 9F
        //     SAP_type_max=010 + maximum_duration (21b)=0x12345        -> 41 23 45
        // p1: explicit=0 id=010 res=1111                               -> 2F
        //     SAP=011 res=11111 boundary_PID=0x0200 res=111            -> 7F 10 07
        let b = [
            0x5F, 0x00, 0x03, 0x23, 0x9F, 0x41, 0x23, 0x45, 0x2F, 0x7F, 0x10, 0x07,
        ];
        let d = VirtualSegmentation::parse_body(&b).unwrap();
        let cfg = d.config.as_ref().unwrap();
        let t = cfg.timescale.unwrap();
        assert_eq!((t.ticks_per_second, t.mdl()), (100, 2));
        assert_eq!(cfg.partitions.len(), 2);
        let p0 = cfg.partitions[0];
        assert_eq!((p0.partition_id, p0.sap_type_max), (1, 2));
        assert_eq!(
            p0.boundary,
            VirtualSegmentationBoundary::Explicit {
                maximum_duration: 0x12345
            }
        );
        let p1 = cfg.partitions[1];
        assert_eq!((p1.partition_id, p1.sap_type_max), (2, 3));
        assert_eq!(p1.boundary, VirtualSegmentationBoundary::reference(0x0200));
        assert_eq!(d.write_body().unwrap(), b);
    }

    #[test]
    fn virtual_segmentation_without_timescale_is_a_five_bit_duration() {
        // num_partitions=001 timescale_flag=0 reserved=1111           -> 2F
        // p0: explicit=1 id=000 res=1111                              -> 8F
        //     SAP=001 maximum_duration (5b)=31 ("up to 31 seconds")    -> 3F
        let b = [0x2F, 0x8F, 0x3F];
        let d = VirtualSegmentation::parse_body(&b).unwrap();
        let cfg = d.config.as_ref().unwrap();
        assert!(cfg.timescale.is_none());
        assert_eq!(
            cfg.partitions[0].boundary,
            VirtualSegmentationBoundary::Explicit {
                maximum_duration: 31
            }
        );
        assert_eq!(d.write_body().unwrap(), b);
        // 32 does not fit 5 bits: rejected, never masked.
        let mut over = d;
        if let Some(c) = over.config.as_mut() {
            c.partitions[0].boundary = VirtualSegmentationBoundary::Explicit {
                maximum_duration: 32,
            };
        }
        assert!(matches!(
            over.write_body(),
            Err(crate::Error::FieldOverflow(..))
        ));
    }

    #[test]
    fn virtual_segmentation_mdl_4_has_a_37_bit_duration() {
        // num_partitions=001 timescale_flag=1 reserved=1111           -> 3F
        // ticks_per_second=1 (21b) field=11 (MDL=4) reserved=1        -> 00 00 0F
        // p0: explicit=1 id=000 res=1111                              -> 8F
        //     SAP=000 maximum_duration (37b)=0x1_2345_6789            -> 01 23 45 67 89
        let b = [0x3F, 0x00, 0x00, 0x0F, 0x8F, 0x01, 0x23, 0x45, 0x67, 0x89];
        let d = VirtualSegmentation::parse_body(&b).unwrap();
        let cfg = d.config.as_ref().unwrap();
        assert_eq!(cfg.timescale.unwrap().mdl(), 4);
        assert_eq!(
            cfg.partitions[0].boundary,
            VirtualSegmentationBoundary::Explicit {
                maximum_duration: 0x1_2345_6789
            }
        );
        assert_eq!(d.write_body().unwrap(), b);
    }

    #[test]
    fn virtual_segmentation_empty_one_byte_and_trailing() {
        let d = VirtualSegmentation::parse_body(&[]).unwrap();
        assert!(d.config.is_none());
        assert!(d.write_body().unwrap().is_empty());
        // Every one-byte body is outside `if (descriptor_length > 1)` and
        // rejected, whatever it would promise (also the all-zero valid-looking 0x0F).
        for one in [0x0Fu8, 0x1F, 0x3F] {
            assert!(matches!(
                &(VirtualSegmentation::parse_body(&[one])),
                Err(crate::error::Error::InvalidDescriptor { .. })
            ));
        }
        // Truncated partition.
        assert!(matches!(
            VirtualSegmentation::parse_body(&[0x3F, 0x8F]),
            Err(crate::Error::BufferTooShort(..))
        ));
        // Two bytes, zero partitions, no timescale: the second byte is trailing.
        let d = VirtualSegmentation::parse_body(&[0x0F, 0xAB]).unwrap();
        assert_eq!(d.trailing, [0xAB]);
        assert_eq!(d.write_body().unwrap(), [0x0F, 0xAB]);
    }

    #[test]
    fn green_spec_vector_and_limits() {
        // Table 2-120: 2 intervals (0x0010,0x0020), 1 max_variation (0x0030), reserved all ones.
        let b = [0b10_111111, 0x00, 0x10, 0x00, 0x20, 0b01_111111, 0x00, 0x30];
        let d = GreenExtension::parse_body(&b).unwrap();
        assert_eq!(d.constant_backlight_voltage_time_intervals, [0x10, 0x20]);
        assert_eq!(d.max_variations, [0x30]);
        assert_eq!(d.write_body().unwrap(), b);
        // 4 entries do not fit the 2-bit count
        let big = GreenExtension::new(vec![0; 4], vec![]);
        assert!(matches!(
            &(big.write_body()),
            Err(crate::error::Error::FieldOverflow(_))
        ));
        assert!(matches!(
            GreenExtension::parse_body(&b[..4]),
            Err(crate::Error::BufferTooShort(..))
        ));
    }

    #[test]
    fn quality_spec_vector() {
        // field_size_bytes=2, 2 metrics: 'PSNR' and 'SSIM' as 32-bit codes.
        let b = [2, 2, b'P', b'S', b'N', b'R', b'S', b'S', b'I', b'M', 0xEE];
        let d = QualityExtension::parse_body(&b).unwrap();
        assert_eq!(d.metric_codes, [0x5053_4E52, 0x5353_494D]);
        assert_eq!(d.trailing, [0xEE]);
        assert_eq!(d.write_body().unwrap(), b);
        assert!(matches!(
            &(QualityExtension::new(1, vec![0; 256]).write_body()),
            Err(crate::error::Error::FieldOverflow(_))
        ));
    }

    #[test]
    fn jxs_round_trip_with_and_without_mdm() {
        let mut b = vec![0u8]; // descriptor_version
        b.extend_from_slice(&[0x07, 0x80, 0x04, 0x38]); // 1920x1080
        b.extend_from_slice(&[0, 0, 0, 100]); // brat
        b.extend_from_slice(&[0, 0, 0x00, 0x19]); // frat
        b.extend_from_slice(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06]); // schar Ppih Plev
        b.extend_from_slice(&[0, 0, 0, 8]); // max_buffer_size
        b.extend_from_slice(&[2, 1, 1, 1]); // buffer model, cicp
        b.push(0b1_1111111); // full range + reserved
        b.push(0b0000_0000); // still_mode, mdm_flag=0, zero_bits
        b.extend_from_slice(&[0xAB, 0xCD]); // private data
        let d = JxsVideo::parse_body(&b).unwrap();
        assert_eq!(d.horizontal_size, 1920);
        assert_eq!(d.ppih, 0x0304);
        assert!(d.mastering_display.is_none());
        assert_eq!(d.private_data, [0xAB, 0xCD]);
        assert_eq!(d.write_body().unwrap(), b);
        // mdm_flag = 1 adds the 24-byte block
        let mut m = b[..b.len() - 2].to_vec();
        let n = m.len();
        m[n - 1] = 0b0100_0000;
        for i in 0..8u8 {
            m.push(0);
            m.push(i);
        }
        m.extend_from_slice(&[0, 0, 0x27, 0x10, 0, 0, 0, 1]);
        m.extend_from_slice(&[0x03, 0xE8, 0x01, 0x90]);
        let d = JxsVideo::parse_body(&m).unwrap();
        let md = d.mastering_display.as_ref().unwrap();
        assert_eq!(md.l_max, 10000);
        assert_eq!(md.max_cll, 1000);
        assert_eq!(d.write_body().unwrap(), m);
        assert!(matches!(
            &(JxsVideo::parse_body(&m[..m.len() - 1])),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }

    /// Each reserved field is width-limited by its type, so a wider value is
    /// unrepresentable and cannot spill into the adjacent syntax bits.
    #[test]
    fn reserved_fields_cannot_hold_more_than_their_width() {
        let g = GreenExtension::new(vec![], vec![]);
        let patched = GreenExtension {
            reserved_a: ReservedOnes::from_bits(0xFF),
            reserved_b: ReservedOnes::from_bits(0xFF),
            ..g
        };
        assert_eq!(
            (patched.reserved_a.get(), patched.reserved_b.get()),
            (0x3F, 0x3F)
        );
        let part =
            VirtualSegmentationPartition::new(0, 0, VirtualSegmentationBoundary::reference(0x1234));
        let part = VirtualSegmentationPartition {
            reserved: ReservedOnes::from_bits(0xFF),
            ..part
        };
        assert_eq!(part.reserved.get(), 0x0F);
        let boundary = VirtualSegmentationBoundary::Reference {
            reserved_before: ReservedOnes::from_bits(0xFF),
            boundary_pid: 0x1234,
            reserved_after: ReservedOnes::from_bits(0xFF),
        };
        if let VirtualSegmentationBoundary::Reference {
            reserved_before,
            reserved_after,
            ..
        } = boundary
        {
            assert_eq!(reserved_before.get(), 0x1F);
            assert_eq!(reserved_after.get(), 0x07);
        }
    }

    #[test]
    fn segmentation_boundary_labels_name_the_flag_branch() {
        assert_eq!(
            VirtualSegmentationBoundary::reference(0x1234).name(),
            "reference partition (explicit_boundary_flag 0)"
        );
        assert_eq!(
            VirtualSegmentationBoundary::Explicit {
                maximum_duration: 0
            }
            .name(),
            "explicit boundary (explicit_boundary_flag 1)"
        );
    }
}
