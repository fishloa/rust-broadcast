//! NAL-unit-type classification + IDR/IRAP keyframe detection for AVC/HEVC/VVC.
//!
//! One reusable helper the demuxers share instead of each hand-rolling keyframe
//! detection. Works on a single NAL unit (header already stripped of any
//! start-code prefix or length prefix) and on a whole access unit carried as an
//! **Annex B** byte stream (start code `00 00 01`) or a **4-byte length-prefixed**
//! buffer, reusing [`crate::annexb`].
//!
//! NAL header layouts and the keyframe/IRAP tables (all cited):
//!
//! - **H.264 / AVC** — ITU-T H.264 §7.3.1 (`nal_unit()`): 1-byte header,
//!   `nal_unit_type` = bits `[4:0]` of byte 0. Table 7-1: a coded slice of an
//!   **IDR** picture is type **5** (the AVC keyframe VCL type); a non-IDR coded
//!   slice is type 1.
//! - **H.265 / HEVC** — ITU-T H.265 §7.3.1.2 (`nal_unit_header()`): 2-byte
//!   header, `nal_unit_type` = bits `[6:1]` of byte 0, i.e. `(byte0 >> 1) & 0x3F`.
//!   Table 7-1: the **IRAP** VCL types are **16..=23** (BLA_W_LP … CRA_NUT,
//!   covering BLA / IDR_W_RADL=19 / IDR_N_LP=20 / CRA_NUT=21) — any of these
//!   starts a random-access point / keyframe.
//! - **H.266 / VVC** — ITU-T H.266 §7.3.1.2 (`nal_unit_header()`): 2-byte header,
//!   `nal_unit_type` = bits `[7:3]` of byte 1, i.e. `(byte1 >> 3) & 0x1F`.
//!   Table 5: the **IRAP** VCL types are **IDR_W_RADL = 7**, **IDR_N_LP = 8**,
//!   and **CRA_NUT = 9** — any of these starts a random-access point / keyframe.
//!
//! # Open-GOP AVC random-access points (issue #595)
//!
//! Broadcast H.264 is frequently **open-GOP**: it never codes an IDR (type 5)
//! at all. Each GOP instead opens with an SPS(7)/PPS(8) pair and a non-IDR
//! I-slice, usually announced by a `recovery_point` SEI message — ITU-T H.264
//! Annex D.1.7 (`recovery_point` syntax) / D.2.7 (semantics): the decoder is
//! guaranteed exact reconstruction `recovery_frame_cnt` pictures after this
//! one, which is exactly what a segmentation anchor needs. [`is_keyframe_nal`]
//! stays IDR-only (existing per-NAL callers keep that strict meaning), but
//! [`access_unit_is_rap`] additionally recognises an AVC access unit as a RAP
//! when it carries a `recovery_point` SEI ([`recovery_point_sei`]) or an SPS —
//! see that function's doc for the full policy. Segments opened this way are
//! non-IDR: correct for open-GOP decode and DASH-IF/CMAF-acceptable, but not a
//! "closed GOP" clean random-access point in the strict sense.

use alloc::vec::Vec;

use crate::annexb::{iter_annexb_nals, iter_length_prefixed_nals};
#[cfg(feature = "h264")]
use crate::bitreader::SLICE_PEEK_BYTES;
#[cfg(any(feature = "h264", feature = "hevc"))]
use crate::bitreader::SPS_PEEK_BYTES;
use crate::bitreader::{BitReader, PPS_PEEK_BYTES};
use crate::rbsp::{EMULATION_BYTE_RUN_LEN, EMULATION_PREVENTION_BYTE};
use broadcast_core::wire::Reader;

// ── AVC (ITU-T H.264 §7.3.1, Table 7-1) ─────────────────────────────────────

/// Mask for the H.264 5-bit `nal_unit_type` in header byte 0 (bits `[4:0]`)
/// — ITU-T H.264 §7.3.1.
pub const NAL_TYPE_MASK: u8 = 0x1F;
/// Byte width of every H.264 NAL header (ITU-T H.264 §7.3.1).
pub const AVC_NAL_HEADER_LEN: usize = 1;
/// H.264 `nal_unit_type` for a coded slice of a non-IDR picture (Table 7-1).
pub const AVC_NAL_SLICE: u8 = 1;
/// H.264 `nal_unit_type` for a coded slice of an **IDR** picture (Table 7-1).
pub const AVC_NAL_IDR: u8 = 5;
/// H.264 `nal_unit_type` for a supplemental enhancement information (SEI)
/// message (Table 7-1).
pub const AVC_NAL_SEI: u8 = 6;
/// H.264 `nal_unit_type` for a sequence parameter set (SPS) (Table 7-1).
pub const AVC_NAL_SPS: u8 = 7;
/// H.264 `nal_unit_type` for a picture parameter set (PPS) (Table 7-1).
pub const AVC_NAL_PPS: u8 = 8;
/// H.264 `nal_unit_type` for an access unit delimiter (AUD) (Table 7-1).
pub const AVC_NAL_AUD: u8 = 9;

/// Byte width of every HEVC/VVC NAL header (ITU-T H.265 §7.3.1.2 /
/// ITU-T H.266 §7.3.1.2).
pub const HEVC_NAL_HEADER_LEN: usize = 2;

/// `payloadType` for the `recovery_point` SEI message — ITU-T H.264 Annex D
/// Table D-1 (syntax D.1.7, semantics D.2.7). Broadcast open-GOP H.264 sends
/// this instead of an IDR to mark a random-access point.
const AVC_SEI_PAYLOAD_TYPE_RECOVERY_POINT: u32 = 6;

// ── HEVC (ITU-T H.265 §7.3.1.2, Table 7-1) ──────────────────────────────────

/// Right shift to reach the HEVC 6-bit `nal_unit_type` in header byte 0.
const HEVC_NAL_TYPE_SHIFT: u8 = 1;
/// Mask for the HEVC 6-bit `nal_unit_type` after the shift.
pub const HEVC_NAL_TYPE_MASK: u8 = 0x3F;
/// First HEVC IRAP `nal_unit_type` (`BLA_W_LP`) — Table 7-1.
const HEVC_IRAP_FIRST: u8 = 16;
/// Last HEVC IRAP `nal_unit_type` (`RSV_IRAP_VCL23`) — Table 7-1.
const HEVC_IRAP_LAST: u8 = 23;
/// Last VCL `nal_unit_type` (`RSV_VCL31`) — Table 7-1.
const HEVC_LAST_VCL: u8 = 31;
/// H.264 `nal_unit_type` of a coded slice of an auxiliary coded picture
/// without partitioning — Table 7-1.
const AVC_NAL_AUX_SLICE: u8 = 19;
/// Last VVC VCL `nal_unit_type` (`RSV_IRAP_11`) — H.266 Table 5.
const VVC_LAST_VCL: u8 = 11;
/// HEVC `BLA_W_LP` `nal_unit_type` — Table 7-1.
const HEVC_BLA_W_LP: u8 = 16;
/// HEVC `BLA_W_RADL` `nal_unit_type` — Table 7-1.
const HEVC_BLA_W_RADL: u8 = 17;
/// HEVC `BLA_N_LP` `nal_unit_type` — Table 7-1.
const HEVC_BLA_N_LP: u8 = 18;
/// HEVC `CRA_NUT` `nal_unit_type` — Table 7-1.
const HEVC_CRA_NUT: u8 = 21;
/// HEVC `RASL_N` `nal_unit_type` — Table 7-1.
const HEVC_RASL_N: u8 = 8;
/// HEVC `RASL_R` `nal_unit_type` — Table 7-1.
const HEVC_RASL_R: u8 = 9;
/// First H.265 non-VCL `nal_unit_type` (`VPS_NUT`, Table 7-1).
const HEVC_FIRST_NON_VCL: u8 = 32;
/// HEVC `IDR_W_RADL` `nal_unit_type` — Table 7-1.
const HEVC_NAL_IDR_W_RADL: u8 = 19;
/// HEVC `IDR_N_LP` `nal_unit_type` — Table 7-1.
const HEVC_NAL_IDR_N_LP: u8 = 20;
/// HEVC `PREFIX_SEI_NUT` `nal_unit_type` — ITU-T H.265 Table 7-1 (type 39).
pub const HEVC_PREFIX_SEI_NUT: u8 = 39;
/// HEVC `SUFFIX_SEI_NUT` `nal_unit_type` — ITU-T H.265 Table 7-1 (type 40).
pub const HEVC_SUFFIX_SEI_NUT: u8 = 40;

// ── VVC (ITU-T H.266 §7.3.1.2, Table 5) ─────────────────────────────────────

/// Right shift to reach the VVC 5-bit `nal_unit_type` in header byte 1.
const VVC_NAL_TYPE_SHIFT: u8 = 3;
/// Mask for the VVC 5-bit `nal_unit_type` after the shift.
const VVC_NAL_TYPE_MASK: u8 = 0x1F;
/// VVC `IDR_W_RADL` `nal_unit_type` — Table 5.
const VVC_NAL_IDR_W_RADL: u8 = 7;
/// VVC `IDR_N_LP` `nal_unit_type` — Table 5.
const VVC_NAL_IDR_N_LP: u8 = 8;
/// VVC `CRA_NUT` `nal_unit_type` — Table 5.
const VVC_NAL_CRA: u8 = 9;
/// VVC `VPS_NUT` `nal_unit_type` — Table 5.
#[cfg(feature = "vvc")]
pub(crate) const VVC_NAL_VPS: u8 = 14;
/// VVC `SPS_NUT` `nal_unit_type` — Table 5.
#[cfg(feature = "vvc")]
pub(crate) const VVC_NAL_SPS: u8 = 15;
/// VVC `PPS_NUT` `nal_unit_type` — Table 5.
#[cfg(feature = "vvc")]
pub(crate) const VVC_NAL_PPS: u8 = 16;
/// Shortest parameter-set NAL unit worth parsing: the 2-byte header and one
/// RBSP byte.
#[cfg(feature = "vvc")]
const VVC_NAL_MIN_LEN: usize = 3;

/// The video codec family a NAL unit belongs to, selecting the NAL-header layout
/// and keyframe/IRAP table used to classify it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NalCodec {
    /// H.264 / AVC — ITU-T H.264 (ISO/IEC 14496-10).
    Avc,
    /// H.265 / HEVC — ITU-T H.265 (ISO/IEC 23008-2).
    Hevc,
    /// H.266 / VVC — ITU-T H.266 (ISO/IEC 23090-3).
    Vvc,
}

impl NalCodec {
    /// The short spec token for this codec family.
    pub fn name(&self) -> &'static str {
        match self {
            NalCodec::Avc => "AVC",
            NalCodec::Hevc => "HEVC",
            NalCodec::Vvc => "VVC",
        }
    }

    /// Minimum NAL-header size in bytes: AVC has a 1-byte header, HEVC and VVC
    /// each have a 2-byte header.
    fn header_len(self) -> usize {
        match self {
            NalCodec::Avc => 1,
            NalCodec::Hevc | NalCodec::Vvc => 2,
        }
    }
}

broadcast_core::impl_spec_display!(NalCodec);

/// H.264 `nal_unit_type` — ITU-T H.264 Table 7-1.
///
/// The reserved and unspecified values keep their wire number in
/// [`AvcNalUnitType::Reserved`].
#[cfg(feature = "h264")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum AvcNalUnitType {
    /// Type 0, unspecified.
    Unspecified,
    /// Type 1, coded slice of a non-IDR picture.
    CodedSliceNonIdr,
    /// Type 2, coded slice data partition A.
    CodedSliceDataPartitionA,
    /// Type 3, coded slice data partition B.
    CodedSliceDataPartitionB,
    /// Type 4, coded slice data partition C.
    CodedSliceDataPartitionC,
    /// Type 5, coded slice of an IDR picture.
    CodedSliceIdr,
    /// Type 6, supplemental enhancement information.
    Sei,
    /// Type 7, sequence parameter set.
    Sps,
    /// Type 8, picture parameter set.
    Pps,
    /// Type 9, access unit delimiter.
    AccessUnitDelimiter,
    /// Type 10, end of sequence.
    EndOfSequence,
    /// Type 11, end of stream.
    EndOfStream,
    /// Type 12, filler data.
    FillerData,
    /// Type 13, sequence parameter set extension.
    SpsExtension,
    /// Type 14, prefix NAL unit.
    PrefixNalUnit,
    /// Type 15, subset sequence parameter set.
    SubsetSps,
    /// Type 20, coded slice extension.
    SliceExtension,
    /// Type 21, coded slice extension for a depth view.
    SliceExtensionDepth,
    /// A reserved or unspecified `nal_unit_type` (its wire value).
    Reserved(u8),
}

#[cfg(feature = "h264")]
impl AvcNalUnitType {
    /// Classify a wire `nal_unit_type`.
    pub fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Unspecified,
            1 => Self::CodedSliceNonIdr,
            2 => Self::CodedSliceDataPartitionA,
            3 => Self::CodedSliceDataPartitionB,
            4 => Self::CodedSliceDataPartitionC,
            5 => Self::CodedSliceIdr,
            6 => Self::Sei,
            7 => Self::Sps,
            8 => Self::Pps,
            9 => Self::AccessUnitDelimiter,
            10 => Self::EndOfSequence,
            11 => Self::EndOfStream,
            12 => Self::FillerData,
            13 => Self::SpsExtension,
            14 => Self::PrefixNalUnit,
            15 => Self::SubsetSps,
            20 => Self::SliceExtension,
            21 => Self::SliceExtensionDepth,
            other => Self::Reserved(other),
        }
    }

    /// The wire `nal_unit_type`.
    pub fn code(&self) -> u8 {
        match self {
            Self::Unspecified => 0,
            Self::CodedSliceNonIdr => 1,
            Self::CodedSliceDataPartitionA => 2,
            Self::CodedSliceDataPartitionB => 3,
            Self::CodedSliceDataPartitionC => 4,
            Self::CodedSliceIdr => 5,
            Self::Sei => 6,
            Self::Sps => 7,
            Self::Pps => 8,
            Self::AccessUnitDelimiter => 9,
            Self::EndOfSequence => 10,
            Self::EndOfStream => 11,
            Self::FillerData => 12,
            Self::SpsExtension => 13,
            Self::PrefixNalUnit => 14,
            Self::SubsetSps => 15,
            Self::SliceExtension => 20,
            Self::SliceExtensionDepth => 21,
            Self::Reserved(value) => *value,
        }
    }

    /// The spec token for this type.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unspecified => "Unspecified",
            Self::CodedSliceNonIdr => "CodedSliceNonIdr",
            Self::CodedSliceDataPartitionA => "CodedSliceDataPartitionA",
            Self::CodedSliceDataPartitionB => "CodedSliceDataPartitionB",
            Self::CodedSliceDataPartitionC => "CodedSliceDataPartitionC",
            Self::CodedSliceIdr => "CodedSliceIdr",
            Self::Sei => "SEI",
            Self::Sps => "SPS",
            Self::Pps => "PPS",
            Self::AccessUnitDelimiter => "AUD",
            Self::EndOfSequence => "EndOfSequence",
            Self::EndOfStream => "EndOfStream",
            Self::FillerData => "FillerData",
            Self::SpsExtension => "SPSExt",
            Self::PrefixNalUnit => "PrefixNalUnit",
            Self::SubsetSps => "SubsetSPS",
            Self::SliceExtension => "SliceExtension",
            Self::SliceExtensionDepth => "SliceExtensionDepth",
            Self::Reserved(_) => "reserved",
        }
    }
}

#[cfg(feature = "h264")]
broadcast_core::impl_spec_display!(AvcNalUnitType, Reserved);

/// H.265 `nal_unit_type` — ITU-T H.265 Table 7-1.
///
/// The reserved and unspecified values keep their wire number in
/// [`HevcNalUnitType::Reserved`].
#[cfg(feature = "hevc")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum HevcNalUnitType {
    /// Type 0, trailing picture, sub-layer non-reference.
    TrailingN,
    /// Type 1, trailing picture, sub-layer reference.
    TrailingR,
    /// Type 2, temporal sub-layer access, non-reference.
    TsaN,
    /// Type 3, temporal sub-layer access, reference.
    TsaR,
    /// Type 4, step-wise temporal sub-layer access, non-reference.
    StsaN,
    /// Type 5, step-wise temporal sub-layer access, reference.
    StsaR,
    /// Type 6, random access decodable leading picture, non-reference.
    RadlN,
    /// Type 7, random access decodable leading picture, reference.
    RadlR,
    /// Type 8, random access skipped leading picture, non-reference.
    RaslN,
    /// Type 9, random access skipped leading picture, reference.
    RaslR,
    /// Type 16, broken link access with leading pictures.
    BlaWLp,
    /// Type 17, broken link access with RADL pictures.
    BlaWRadl,
    /// Type 18, broken link access with no leading pictures.
    BlaNLp,
    /// Type 19, IDR with RADL pictures.
    IdrWRadl,
    /// Type 20, IDR with no leading pictures.
    IdrNLp,
    /// Type 21, clean random access.
    CraNut,
    /// Type 32, video parameter set.
    VpsNut,
    /// Type 33, sequence parameter set.
    SpsNut,
    /// Type 34, picture parameter set.
    PpsNut,
    /// Type 35, access unit delimiter.
    AudNut,
    /// Type 36, end of sequence.
    EosNut,
    /// Type 37, end of bitstream.
    EobNut,
    /// Type 38, filler data.
    FdNut,
    /// Type 39, prefix supplemental enhancement information.
    PrefixSeiNut,
    /// Type 40, suffix supplemental enhancement information.
    SuffixSeiNut,
    /// A reserved or unspecified `nal_unit_type` (its wire value).
    Reserved(u8),
}

#[cfg(feature = "hevc")]
impl HevcNalUnitType {
    /// Classify a wire `nal_unit_type`.
    pub fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::TrailingN,
            1 => Self::TrailingR,
            2 => Self::TsaN,
            3 => Self::TsaR,
            4 => Self::StsaN,
            5 => Self::StsaR,
            6 => Self::RadlN,
            7 => Self::RadlR,
            8 => Self::RaslN,
            9 => Self::RaslR,
            16 => Self::BlaWLp,
            17 => Self::BlaWRadl,
            18 => Self::BlaNLp,
            19 => Self::IdrWRadl,
            20 => Self::IdrNLp,
            21 => Self::CraNut,
            32 => Self::VpsNut,
            33 => Self::SpsNut,
            34 => Self::PpsNut,
            35 => Self::AudNut,
            36 => Self::EosNut,
            37 => Self::EobNut,
            38 => Self::FdNut,
            39 => Self::PrefixSeiNut,
            40 => Self::SuffixSeiNut,
            other => Self::Reserved(other),
        }
    }

    /// The wire `nal_unit_type`.
    pub fn code(&self) -> u8 {
        match self {
            Self::TrailingN => 0,
            Self::TrailingR => 1,
            Self::TsaN => 2,
            Self::TsaR => 3,
            Self::StsaN => 4,
            Self::StsaR => 5,
            Self::RadlN => 6,
            Self::RadlR => 7,
            Self::RaslN => 8,
            Self::RaslR => 9,
            Self::BlaWLp => 16,
            Self::BlaWRadl => 17,
            Self::BlaNLp => 18,
            Self::IdrWRadl => 19,
            Self::IdrNLp => 20,
            Self::CraNut => 21,
            Self::VpsNut => 32,
            Self::SpsNut => 33,
            Self::PpsNut => 34,
            Self::AudNut => 35,
            Self::EosNut => 36,
            Self::EobNut => 37,
            Self::FdNut => 38,
            Self::PrefixSeiNut => 39,
            Self::SuffixSeiNut => 40,
            Self::Reserved(value) => *value,
        }
    }

    /// The spec token for this type.
    pub fn name(&self) -> &'static str {
        match self {
            Self::TrailingN => "TRAIL_N",
            Self::TrailingR => "TRAIL_R",
            Self::TsaN => "TSA_N",
            Self::TsaR => "TSA_R",
            Self::StsaN => "STSA_N",
            Self::StsaR => "STSA_R",
            Self::RadlN => "RADL_N",
            Self::RadlR => "RADL_R",
            Self::RaslN => "RASL_N",
            Self::RaslR => "RASL_R",
            Self::BlaWLp => "BLA_W_LP",
            Self::BlaWRadl => "BLA_W_RADL",
            Self::BlaNLp => "BLA_N_LP",
            Self::IdrWRadl => "IDR_W_RADL",
            Self::IdrNLp => "IDR_N_LP",
            Self::CraNut => "CRA_NUT",
            Self::VpsNut => "VPS_NUT",
            Self::SpsNut => "SPS_NUT",
            Self::PpsNut => "PPS_NUT",
            Self::AudNut => "AUD_NUT",
            Self::EosNut => "EOS_NUT",
            Self::EobNut => "EOB_NUT",
            Self::FdNut => "FD_NUT",
            Self::PrefixSeiNut => "PREFIX_SEI_NUT",
            Self::SuffixSeiNut => "SUFFIX_SEI_NUT",
            Self::Reserved(_) => "reserved",
        }
    }
}

#[cfg(feature = "hevc")]
broadcast_core::impl_spec_display!(HevcNalUnitType, Reserved);

/// The raw `nal_unit_type` from a single NAL unit's header, or `None` if the
/// slice is shorter than that codec's NAL header.
///
/// `nal` must be one NAL unit with any start-code / length prefix already
/// removed (its first byte is the NAL header). Bit layout per
/// [module docs](crate::nal): AVC `byte0[4:0]`, HEVC `(byte0 >> 1) & 0x3F`,
/// VVC `(byte1 >> 3) & 0x1F`.
pub fn nal_unit_type(codec: NalCodec, nal: &[u8]) -> Option<u8> {
    if nal.len() < codec.header_len() {
        return None;
    }
    Some(match codec {
        NalCodec::Avc => nal[0] & NAL_TYPE_MASK,
        NalCodec::Hevc => (nal[0] >> HEVC_NAL_TYPE_SHIFT) & HEVC_NAL_TYPE_MASK,
        NalCodec::Vvc => (nal[1] >> VVC_NAL_TYPE_SHIFT) & VVC_NAL_TYPE_MASK,
    })
}

/// `u(8)` `profile_idc` at the start of an H.264 SPS (ITU-T H.264 §7.3.2.1.1).
const AVC_PROFILE_IDC_BITS: usize = 8;
/// `constraint_set0..5_flags` (6) and `reserved_zero_2bits` (2), which together
/// are `u(8)` (§7.3.2.1.1).
const AVC_CONSTRAINT_FLAGS_BITS: usize = 8;
/// `u(8)` `level_idc` (§7.3.2.1.1).
const AVC_LEVEL_IDC_BITS: usize = 8;
/// RBSP bytes of an H.264 SPS prefix that are unescaped to reach
/// `seq_parameter_set_id`: 24 fixed bits then three Exp-Golomb codes, none of
/// which looks past bit 130.
const AVC_SPS_ID_PREFIX_BYTES: usize = SPS_PEEK_BYTES;
/// RBSP bytes of an H.264 slice NAL prefix that are unescaped to reach
/// `pic_parameter_set_id`: three Exp-Golomb codes, at most bit 130 (the bound
/// `slice_header` uses).
#[cfg(feature = "h264")]
const AVC_SLICE_HEADER_PREFIX_BYTES: usize = SLICE_PEEK_BYTES;
/// RBSP bytes of an H.264 PPS prefix that are unescaped to reach
/// `seq_parameter_set_id`: two Exp-Golomb codes, at most bit 66.
const AVC_PPS_ID_PREFIX_BYTES: usize = PPS_PEEK_BYTES;
/// Largest `sps_seq_parameter_set_id` / `pps_seq_parameter_set_id` an H.265
/// stream codes in `ue(v)` (ITU-T H.265 §7.4.3.2.1, §7.4.3.3.1: 0..=15).
#[cfg(feature = "hevc")]
const HEVC_SPS_ID_MAX: u64 = 15;
/// Largest `pps_pic_parameter_set_id` (ITU-T H.265 §7.4.3.3.1: 0..=63).
#[cfg(feature = "hevc")]
const HEVC_PPS_ID_MAX: u64 = 63;
/// Bytes of an H.265 parameter set's RBSP prefix that are unescaped to reach
/// its first two Exp-Golomb codes: they never look past bit 130.
#[cfg(feature = "hevc")]
const HEVC_ID_PREFIX_BYTES: usize = SPS_PEEK_BYTES;
/// `u(4)` `sps_video_parameter_set_id` (H.265 §7.3.2.2.1).
#[cfg(feature = "hevc")]
const HEVC_SPS_VPS_ID_BITS: usize = 4;
/// `u(3)` `sps_max_sub_layers_minus1` (H.265 §7.3.2.2.1).
#[cfg(feature = "hevc")]
const HEVC_SPS_MAX_SUB_LAYERS_MINUS1_BITS: usize = 3;
/// `nuh_layer_id` of the base layer: only it is read, because a higher layer's
/// parameter-set header interleaves the layer's own fields (§7.3.1.2).
#[cfg(feature = "hevc")]
const HEVC_BASE_LAYER_ID: u8 = 0;
/// The bit of header byte 0 that is the high bit of `nuh_layer_id`.
#[cfg(feature = "hevc")]
const HEVC_NAL_LAYER_ID_HIGH_BIT: u8 = 0x01;
/// Shift of the low five bits of `nuh_layer_id` in header byte 1.
#[cfg(feature = "hevc")]
const HEVC_NAL_LAYER_ID_LOW_BITS_SHIFT: u8 = 3;

/// Whether an H.265 NAL unit's `nuh_layer_id` is 0 (§7.3.1.2), `None` when the
/// header is not whole.
#[cfg(feature = "hevc")]
fn hevc_is_base_layer(nal: &[u8]) -> Option<bool> {
    let [b0, b1, ..] = nal else { return None };
    Some(
        b0 & HEVC_NAL_LAYER_ID_HIGH_BIT == HEVC_BASE_LAYER_ID
            && b1 >> HEVC_NAL_LAYER_ID_LOW_BITS_SHIFT == HEVC_BASE_LAYER_ID,
    )
}

/// One `ue(v)` parameter-set id as a `u8`, `None` above `max`.
#[cfg(feature = "hevc")]
fn parameter_set_id(value: u64, max: u64) -> Option<u8> {
    (value <= max).then(|| u8::try_from(value).ok()).flatten()
}

/// Largest `seq_parameter_set_id` (ITU-T H.264 §7.4.2.1.1).
const AVC_SPS_ID_MAX: u64 = 31;

/// `seq_parameter_set_id` of an H.264 SPS NAL unit (header included), read
/// from the SPS's own RBSP prefix; `None` when it does not decode (ITU-T H.264
/// §7.3.2.1.1).
///
/// `profile_idc`(8), `constraint_set0..5_flags`(6), `reserved_zero_2bits`(2)
/// and `level_idc`(8) precede the id, so only the first 32 RBSP bytes are
/// read.
pub fn avc_sps_id(nal: &[u8]) -> Option<u8> {
    let end = nal.len().min(AVC_NAL_HEADER_LEN + AVC_SPS_ID_PREFIX_BYTES);
    let body = nal.get(AVC_NAL_HEADER_LEN..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "H.264 SPS").ok()?;
    r.read_bits(AVC_PROFILE_IDC_BITS, "profile_idc").ok()?;
    r.read_bits(AVC_CONSTRAINT_FLAGS_BITS, "constraint_set_flags")
        .ok()?;
    r.read_bits(AVC_LEVEL_IDC_BITS, "level_idc").ok()?;
    u8::try_from(r.read_ue("seq_parameter_set_id").ok()?).ok()
}

/// The whole `pic_parameter_set_id` `ue(v)` of an H.264 or H.265 PPS NAL unit
/// (header included), widened to `u64` so a damaged stream that codes an id
/// above the legal range still gets its own key; `None` when it does not
/// decode, or for a codec whose PPS does not open with it (ITU-T H.264
/// §7.3.2.2, ITU-T H.265 §7.3.2.3.1).
pub fn pps_pic_parameter_set_id(codec: NalCodec, nal: &[u8]) -> Option<u64> {
    let header_len = match codec {
        NalCodec::Avc => AVC_NAL_HEADER_LEN,
        NalCodec::Hevc => HEVC_NAL_HEADER_LEN,
        _ => return None,
    };
    let end = nal.len().min(header_len + AVC_PPS_ID_PREFIX_BYTES);
    let body = nal.get(header_len..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "PPS").ok()?;
    r.read_ue("pic_parameter_set_id").ok()
}

/// `(pps_id, sps_id)` — `pic_parameter_set_id` and `seq_parameter_set_id`, the
/// first two `ue(v)`s of an H.264 PPS NAL unit (header included) — or `None`
/// when they do not decode (ITU-T H.264 §7.3.2.2).
#[cfg(feature = "h264")]
pub fn avc_pps_ids(nal: &[u8]) -> Option<(u8, u8)> {
    let end = nal.len().min(AVC_NAL_HEADER_LEN + AVC_PPS_ID_PREFIX_BYTES);
    let body = nal.get(AVC_NAL_HEADER_LEN..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "H.264 PPS").ok()?;
    let pps_id = u8::try_from(r.read_ue("pic_parameter_set_id").ok()?).ok()?;
    let sps_id = u8::try_from(r.read_ue("seq_parameter_set_id").ok()?).ok()?;
    Some((pps_id, sps_id))
}

/// `pic_parameter_set_id` of an H.264 coded slice NAL unit (header included):
/// the third `ue(v)` of the slice header, after `first_mb_in_slice` and
/// `slice_type` (ITU-T H.264 §7.3.3). `None` when it does not decode.
#[cfg(feature = "h264")]
pub fn avc_slice_pps_id(nal: &[u8]) -> Option<u8> {
    let end = nal
        .len()
        .min(AVC_NAL_HEADER_LEN + AVC_SLICE_HEADER_PREFIX_BYTES);
    let body = nal.get(AVC_NAL_HEADER_LEN..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "H.264 slice header").ok()?;
    r.read_ue("first_mb_in_slice").ok()?;
    r.read_ue("slice_type").ok()?;
    u8::try_from(r.read_ue("pic_parameter_set_id").ok()?).ok()
}

/// `sps_seq_parameter_set_id` of an H.265 SPS NAL unit (2-byte header
/// included), or `None` when it does not decode or the NAL is not base-layer
/// (ITU-T H.265 §7.3.2.2.1).
#[cfg(feature = "hevc")]
pub fn hevc_sps_id(nal: &[u8]) -> Option<u8> {
    if !hevc_is_base_layer(nal)? {
        return None;
    }
    let body = nal.get(HEVC_NAL_HEADER_LEN..)?;
    let mut r = BitReader::with_unescape(body, "H.265 SPS").ok()?;
    r.read_bits(HEVC_SPS_VPS_ID_BITS, "sps_video_parameter_set_id")
        .ok()?;
    let max_sub_layers_minus1 = r
        .read_bits(
            HEVC_SPS_MAX_SUB_LAYERS_MINUS1_BITS,
            "sps_max_sub_layers_minus1",
        )
        .ok()? as u8;
    r.read_flag("sps_temporal_id_nesting_flag").ok()?;
    crate::sps::decode_ptl(&mut r, true, max_sub_layers_minus1).ok()?;
    parameter_set_id(r.read_ue("sps_seq_parameter_set_id").ok()?, HEVC_SPS_ID_MAX)
}

/// `vps_video_parameter_set_id` of an H.265 VPS NAL unit (2-byte header
/// included): the `u(4)` after the header, 0..=15 (ITU-T H.265 §7.3.2.1,
/// §7.4.3.1). `None` when the NAL unit ends before it or is not base-layer.
#[cfg(feature = "hevc")]
pub fn hevc_vps_id(nal: &[u8]) -> Option<u8> {
    if !hevc_is_base_layer(nal)? {
        return None;
    }
    let mut r =
        BitReader::with_unescape_prefix(nal.get(HEVC_NAL_HEADER_LEN..)?, "H.265 VPS").ok()?;
    u8::try_from(
        r.read_bits(HEVC_SPS_VPS_ID_BITS, "vps_video_parameter_set_id")
            .ok()?,
    )
    .ok()
}

/// `pps_pic_parameter_set_id` of an H.265 PPS NAL unit (2-byte header
/// included): the first `ue(v)`, 0..=63 (ITU-T H.265 §7.3.2.3.1, §7.4.3.3.1).
/// `None` when it does not decode, is out of range or the NAL is not
/// base-layer. [`hevc_pps_ids`] also reads the SPS id the PPS refers to.
#[cfg(feature = "hevc")]
pub fn hevc_pps_id(nal: &[u8]) -> Option<u8> {
    if !hevc_is_base_layer(nal)? {
        return None;
    }
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PPS_PEEK_BYTES);
    let body = nal.get(HEVC_NAL_HEADER_LEN..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "H.265 PPS").ok()?;
    parameter_set_id(r.read_ue("pps_pic_parameter_set_id").ok()?, HEVC_PPS_ID_MAX)
}

/// `(pps_pic_parameter_set_id, pps_seq_parameter_set_id)` of an H.265 PPS NAL
/// unit (2-byte header included), or `None` when it does not decode or the NAL
/// is not base-layer (ITU-T H.265 §7.3.2.3.1).
#[cfg(feature = "hevc")]
pub fn hevc_pps_ids(nal: &[u8]) -> Option<(u8, u8)> {
    if !hevc_is_base_layer(nal)? {
        return None;
    }
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + PPS_PEEK_BYTES);
    let body = nal.get(HEVC_NAL_HEADER_LEN..end)?;
    let mut r = BitReader::with_unescape_prefix(body, "H.265 PPS").ok()?;
    let pps_id = parameter_set_id(r.read_ue("pps_pic_parameter_set_id").ok()?, HEVC_PPS_ID_MAX)?;
    let sps_id = parameter_set_id(r.read_ue("pps_seq_parameter_set_id").ok()?, HEVC_SPS_ID_MAX)?;
    Some((pps_id, sps_id))
}

/// `slice_pic_parameter_set_id` of an H.265 base-layer, independent slice
/// segment (2-byte header included); `None` for anything else — a dependent
/// segment carries overrides instead of the id (§7.3.6.1).
#[cfg(feature = "hevc")]
pub fn hevc_slice_pps_id(nal: &[u8]) -> Option<u8> {
    let t = nal_unit_type(NalCodec::Hevc, nal)?;
    if t > HEVC_LAST_VCL || hevc_is_base_layer(nal) != Some(true) {
        return None;
    }
    let end = nal.len().min(HEVC_NAL_HEADER_LEN + HEVC_ID_PREFIX_BYTES);
    let mut r =
        BitReader::with_unescape_prefix(nal.get(HEVC_NAL_HEADER_LEN..end)?, "H.265 slice header")
            .ok()?;
    if !r.read_flag("first_slice_segment_in_pic_flag").ok()? {
        return None;
    }
    if (HEVC_IRAP_FIRST..=HEVC_LAST_VCL).contains(&t) {
        r.read_flag("no_output_of_prior_pics_flag").ok()?;
    }
    parameter_set_id(
        r.read_ue("slice_pic_parameter_set_id").ok()?,
        HEVC_PPS_ID_MAX,
    )
}

/// One H.264 sequence parameter set NAL unit (type 7), NAL header included.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcSequenceParameterSet {
    bytes: Vec<u8>,
}

impl AvcSequenceParameterSet {
    /// Wrap a whole SPS NAL unit (header included).
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The NAL unit's bytes, header included.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume the wrapper and return the NAL unit's bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// One H.264 picture parameter set NAL unit (type 8), NAL header included.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcPictureParameterSet {
    bytes: Vec<u8>,
}

impl AvcPictureParameterSet {
    /// Wrap a whole PPS NAL unit (header included).
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The NAL unit's bytes, header included.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume the wrapper and return the NAL unit's bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(feature = "isobmff")]
impl From<AvcSequenceParameterSet> for isobmff::AvcSps {
    fn from(v: AvcSequenceParameterSet) -> Self {
        isobmff::AvcSps::new(v.bytes)
    }
}

#[cfg(feature = "isobmff")]
impl From<AvcPictureParameterSet> for isobmff::AvcPps {
    fn from(v: AvcPictureParameterSet) -> Self {
        isobmff::AvcPps::new(v.bytes)
    }
}

/// The in-band SPS (type 7) and PPS (type 8) NAL units of a 4-byte
/// length-prefixed H.264 access unit. Empty lists if the buffer is malformed
/// or carries none.
///
/// One set per `seq_parameter_set_id` (0..=31, ITU-T H.264 §7.4.2.1.1) and per
/// `pic_parameter_set_id` (0..=255, §7.4.2.2), a later one replacing an earlier
/// one of the same id, so the lists hold at most 32 and 256 sets however many
/// the unit carries. A set whose id does not decode or is out of range is
/// ignored.
pub fn avc_access_unit_parameter_sets(
    au: &[u8],
) -> (Vec<AvcSequenceParameterSet>, Vec<AvcPictureParameterSet>) {
    let mut sps: Vec<(u8, AvcSequenceParameterSet)> = Vec::new();
    let mut pps: Vec<(u8, AvcPictureParameterSet)> = Vec::new();
    for nal in iter_length_prefixed_nals(au).unwrap_or_default() {
        match parameter_set_kind(NalCodec::Avc, nal) {
            Some(ParameterSetKind::Sps) => {
                if let Some(id) = avc_sps_id(nal).filter(|&id| u64::from(id) <= AVC_SPS_ID_MAX) {
                    keep_by_id(&mut sps, id, AvcSequenceParameterSet::new(nal.to_vec()));
                }
            }
            Some(ParameterSetKind::Pps) => {
                if let Some(id) = pps_pic_parameter_set_id(NalCodec::Avc, nal)
                    .and_then(|id| u8::try_from(id).ok())
                {
                    keep_by_id(&mut pps, id, AvcPictureParameterSet::new(nal.to_vec()));
                }
            }
            _ => {}
        }
    }
    (
        sps.into_iter().map(|(_, set)| set).collect(),
        pps.into_iter().map(|(_, set)| set).collect(),
    )
}

/// Keeps `set` under `id`, in place of an earlier one with the same id (the
/// id names the set a later slice refers to, so the latest wins) and in
/// first-seen order otherwise; at most one entry per id.
fn keep_by_id<T>(kept: &mut Vec<(u8, T)>, id: u8, set: T) {
    match kept.iter_mut().find(|(kept_id, _)| *kept_id == id) {
        Some(slot) => slot.1 = set,
        None => kept.push((id, set)),
    }
}

/// Whether a single NAL unit is an IDR/IRAP VCL type (a random-access keyframe
/// slice) for `codec`.
///
/// - AVC: type 5 (IDR slice).
/// - HEVC: types 16..=23 (IRAP: BLA / IDR / CRA).
/// - VVC: types 7 (IDR_W_RADL), 8 (IDR_N_LP), 9 (CRA_NUT).
///
/// Returns `false` for a slice too short to carry a NAL header.
pub fn is_keyframe_nal(codec: NalCodec, nal: &[u8]) -> bool {
    match nal_unit_type(codec, nal) {
        None => false,
        Some(t) => match codec {
            NalCodec::Avc => t == AVC_NAL_IDR,
            NalCodec::Hevc => (HEVC_IRAP_FIRST..=HEVC_IRAP_LAST).contains(&t),
            NalCodec::Vvc => t == VVC_NAL_IDR_W_RADL || t == VVC_NAL_IDR_N_LP || t == VVC_NAL_CRA,
        },
    }
}

/// Whether a single NAL unit is an **IDR** slice for `codec`: the strict
/// subset of [`is_keyframe_nal`] that excludes CRA and BLA pictures.
///
/// - AVC: type 5.
/// - HEVC: types 19 (`IDR_W_RADL`) and 20 (`IDR_N_LP`).
/// - VVC: types 7 (`IDR_W_RADL`) and 8 (`IDR_N_LP`).
pub fn is_idr_nal(codec: NalCodec, nal: &[u8]) -> bool {
    match nal_unit_type(codec, nal) {
        None => false,
        Some(t) => match codec {
            NalCodec::Avc => t == AVC_NAL_IDR,
            NalCodec::Hevc => t == HEVC_NAL_IDR_W_RADL || t == HEVC_NAL_IDR_N_LP,
            NalCodec::Vvc => t == VVC_NAL_IDR_W_RADL || t == VVC_NAL_IDR_N_LP,
        },
    }
}

/// Whether a single NAL unit is a VCL NAL unit (carries coded slice data) for
/// `codec`: AVC types 1 to 5 and 19, HEVC types 0 to 31, VVC types 0 to 11.
/// A slice too short to carry a NAL header is not.
pub fn is_vcl_nal(codec: NalCodec, nal: &[u8]) -> bool {
    match nal_unit_type(codec, nal) {
        None => false,
        Some(t) => match codec {
            NalCodec::Avc => (AVC_NAL_SLICE..=AVC_NAL_IDR).contains(&t) || t == AVC_NAL_AUX_SLICE,
            NalCodec::Hevc => t <= HEVC_LAST_VCL,
            NalCodec::Vvc => t <= VVC_LAST_VCL,
        },
    }
}

/// Whether a 4-byte **length-prefixed** access unit contains an IDR slice for
/// `codec` ([`is_idr_nal`]). A malformed buffer yields `false`.
pub fn access_unit_is_idr(codec: NalCodec, au: &[u8]) -> bool {
    match iter_length_prefixed_nals(au) {
        Ok(nals) => nals.iter().any(|nal| is_idr_nal(codec, nal)),
        Err(_) => false,
    }
}

/// Whether an access unit contains any keyframe/IRAP VCL NAL unit for `codec`.
///
/// Iterates the NAL units of `au` — as a 4-byte **length-prefixed** buffer when
/// `length_prefixed` is `true`, otherwise as an **Annex B** byte stream — and
/// returns `true` if any is a keyframe per [`is_keyframe_nal`]. A malformed
/// length-prefixed buffer (a declared length running past the end) yields
/// `false` rather than an error, since "no detectable keyframe" is the safe
/// answer for keyframe gating.
pub fn access_unit_is_keyframe(codec: NalCodec, au: &[u8], length_prefixed: bool) -> bool {
    if length_prefixed {
        match iter_length_prefixed_nals(au) {
            Ok(nals) => nals.iter().any(|nal| is_keyframe_nal(codec, nal)),
            Err(_) => false,
        }
    } else {
        iter_annexb_nals(au).any(|nal| is_keyframe_nal(codec, nal))
    }
}

/// Iterator over the emulation-prevention-unescaped bytes of an H.264 NAL body
/// (ITU-T H.264 §7.4.1 `emulation_prevention_three_byte`): every `00 00 03`
/// triplet in the input collapses to `00 00`, matching `unescape()` in
/// [`crate::bitreader`] but streamed byte-at-a-time so a SEI walk can stop
/// early without allocating a copy of the whole NAL.
struct EbspBytes<'a> {
    nal: &'a [u8],
    pos: usize,
    zero_run: u8,
}

impl<'a> EbspBytes<'a> {
    fn new(nal: &'a [u8]) -> Self {
        Self {
            nal,
            pos: 0,
            zero_run: 0,
        }
    }
}

impl Iterator for EbspBytes<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        while self.pos < self.nal.len() {
            let b = self.nal[self.pos];
            self.pos += 1;
            if self.zero_run >= EMULATION_BYTE_RUN_LEN as u8 && b == EMULATION_PREVENTION_BYTE {
                // emulation_prevention_three_byte: dropped, run resets.
                self.zero_run = 0;
                continue;
            }
            self.zero_run = if b == 0 {
                self.zero_run.saturating_add(1)
            } else {
                0
            };
            return Some(b);
        }
        None
    }
}

/// Read one SEI `payloadType`/`payloadSize` varint (ITU-T H.264 §7.3.2.3.1
/// `sei_payload()`): a run of `0xFF` bytes (each worth 255) terminated by a
/// final byte `< 0xFF` that is added to the running total. Returns `None` if
/// the byte stream runs out before the terminating byte, or if the running
/// total would overflow `u32` (a hostile ~16.8 M-byte `0xFF` run; no real
/// payload type/size comes near it).
fn read_sei_varint(bytes: &mut impl Iterator<Item = u8>) -> Option<u32> {
    let mut value: u32 = 0;
    loop {
        let b = bytes.next()?;
        value = value.checked_add(u32::from(b))?;
        if b != SEI_SIZE_ESCAPE_BYTE {
            return Some(value);
        }
    }
}

/// Whether a single H.264 SEI NAL unit (type 6) carries a `recovery_point` SEI
/// message — ITU-T H.264 Annex D.1.7 (syntax) / D.2.7 (semantics): the
/// open-GOP random-access point signal broadcast encoders send instead of an
/// IDR.
///
/// Walks each `sei_message()` in the NAL's RBSP (§7.3.2.3 `sei_rbsp()`;
/// `payloadType` then `payloadSize`, each coded as a run of `0xFF` bytes
/// terminated by a final byte `< 0xFF`), skipping `payloadSize` bytes to
/// reach the next message — real broadcast
/// streams commonly pack `buffering_period`/`pic_timing`/`recovery_point`
/// together in one SEI NAL, so every message in the NAL is checked, not just
/// the first. Returns `false` for anything that isn't a type-6 NAL, is too
/// short, or fails to parse — SEI is non-VCL, so a malformed one is simply not
/// a recognised RAP signal rather than an error.
pub fn recovery_point_sei(nal: &[u8]) -> bool {
    if nal_unit_type(NalCodec::Avc, nal) != Some(AVC_NAL_SEI) {
        return false;
    }
    let mut bytes = EbspBytes::new(&nal[NalCodec::Avc.header_len()..]).peekable();
    loop {
        let Some(payload_type) = read_sei_varint(&mut bytes) else {
            return false;
        };
        let Some(payload_size) = read_sei_varint(&mut bytes) else {
            return false;
        };
        if payload_type == AVC_SEI_PAYLOAD_TYPE_RECOVERY_POINT {
            return true;
        }
        for _ in 0..payload_size {
            if bytes.next().is_none() {
                return false;
            }
        }
        // No more sei_message()s to try (whatever remains, if anything, is
        // rbsp_trailing_bits — ITU-T H.264 §7.3.2.3 `sei_rbsp()`).
        if bytes.peek().is_none() {
            return false;
        }
    }
}

/// The `recovery_point` SEI message's fields — ITU-T H.264 §D.1.8 (syntax) /
/// §D.2.8 (semantics): the open-GOP random-access point signal broadcast
/// encoders send instead of an IDR.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvcRecoveryPoint {
    recovery_frame_cnt: u32,
    exact_match: bool,
    broken_link: bool,
}

impl AvcRecoveryPoint {
    /// A recovery point from its decoded fields.
    #[must_use]
    pub fn new(recovery_frame_cnt: u32, exact_match: bool, broken_link: bool) -> Self {
        Self {
            recovery_frame_cnt,
            exact_match,
            broken_link,
        }
    }

    /// `recovery_frame_cnt`: `frame_num` increments until the pictures are
    /// correct.
    #[must_use]
    pub fn recovery_frame_cnt(&self) -> u32 {
        self.recovery_frame_cnt
    }

    /// `exact_match_flag`: decoding from the recovery point reproduces the
    /// stream exactly.
    #[must_use]
    pub fn exact_match(&self) -> bool {
        self.exact_match
    }

    /// `broken_link_flag`: pictures between the broken link and the recovery
    /// point are not output.
    #[must_use]
    pub fn broken_link(&self) -> bool {
        self.broken_link
    }
}

/// The kind of random-access point a coded access unit opens at.
///
/// One classification for a consumer that must start decoding mid-stream (a
/// live join): which NAL types and SEI signals each codec uses are
/// [the module's](self) RAP rules, so this reads a canonical (4-byte
/// length-prefixed) access unit once and answers with the strongest signal it
/// carries, in this order: an IDR, a recovery point, an H.265 BLA, an H.265 /
/// H.266 CRA, then the SPS+intra fallback [`access_unit_is_rap`] uses.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RapKind {
    /// An IDR picture (H.264 type 5; H.265 types 19/20; H.266 types 7/8):
    /// self-contained.
    Idr,
    /// An H.265 BLA picture (types 16..=18): self-contained; its RASL
    /// pictures are dropped.
    Bla,
    /// An H.265 CRA (21) or H.266 CRA (9) picture: self-contained; its RASL
    /// pictures are dropped.
    Cra,
    /// An H.264 access unit announced by a `recovery_point` SEI (Annex
    /// D.2.8). Decoding from here may reference unavailable pictures, and
    /// correct output is only guaranteed from the recovery point in output
    /// order.
    RecoveryPoint(AvcRecoveryPoint),
    /// An H.264 access unit with an SPS and an I slice but neither an IDR nor
    /// a recovery-point SEI: [`access_unit_is_rap`]'s open-GOP fallback.
    SpsIntra,
}

impl RapKind {
    /// Whether decoding from this point needs no earlier picture: IDR, BLA and
    /// CRA (once RASL pictures are dropped). A recovery point and the SPS+I
    /// fallback are not self-contained.
    #[must_use]
    pub fn is_self_contained(&self) -> bool {
        matches!(self, RapKind::Idr | RapKind::Bla | RapKind::Cra)
    }

    /// The short spec-token label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            RapKind::Idr => "IDR",
            RapKind::Bla => "BLA",
            RapKind::Cra => "CRA",
            RapKind::RecoveryPoint(_) => "recovery_point",
            RapKind::SpsIntra => "SPS+I",
        }
    }
}

broadcast_core::impl_spec_display!(RapKind);

/// The random-access-point kind of one canonical (4-byte length-prefixed)
/// access unit, or `None` when it opens none.
pub fn rap_kind_of_access_unit(codec: NalCodec, au: &[u8]) -> Option<RapKind> {
    let nals = iter_length_prefixed_nals(au).ok()?;
    rap_kind_of_nals(codec, &nals, au)
}

/// The random-access-point kind of an access unit given its own NAL units
/// (4-byte length-prefixed ones, so the H.264 SPS+I check reads the same
/// buffer).
fn rap_kind_of_nals(codec: NalCodec, nals: &[&[u8]], au: &[u8]) -> Option<RapKind> {
    match codec {
        NalCodec::Avc => {
            if nals
                .iter()
                .any(|nal| nal_unit_type(NalCodec::Avc, nal) == Some(AVC_NAL_IDR))
            {
                return Some(RapKind::Idr);
            }
            if let Some(point) = nals.iter().find_map(|nal| avc_recovery_point(nal)) {
                return Some(RapKind::RecoveryPoint(point));
            }
            access_unit_is_rap(NalCodec::Avc, au, true).then_some(RapKind::SpsIntra)
        }
        NalCodec::Hevc | NalCodec::Vvc => nals
            .iter()
            .filter_map(|nal| nal_unit_type(codec, nal))
            .find(|&t| is_rap_kind_type(codec, t))
            .map(|t| rap_kind_from_type(codec, t)),
    }
}

/// Whether `nal_unit_type` `t` opens a [`RapKind`] of its own (IDR, BLA or
/// CRA) for `codec`; reserved IRAP types do not (decoders ignore them).
fn is_rap_kind_type(codec: NalCodec, t: u8) -> bool {
    matches!(
        (codec, t),
        (
            NalCodec::Hevc,
            HEVC_BLA_W_LP
                | HEVC_BLA_W_RADL
                | HEVC_BLA_N_LP
                | HEVC_NAL_IDR_W_RADL
                | HEVC_NAL_IDR_N_LP
                | HEVC_CRA_NUT
        ) | (
            NalCodec::Vvc,
            VVC_NAL_IDR_W_RADL | VVC_NAL_IDR_N_LP | VVC_NAL_CRA
        )
    )
}

/// The kind an IDR, BLA or CRA `nal_unit_type` (see [`is_rap_kind_type`])
/// opens.
fn rap_kind_from_type(codec: NalCodec, t: u8) -> RapKind {
    match (codec, t) {
        (NalCodec::Hevc, HEVC_NAL_IDR_W_RADL | HEVC_NAL_IDR_N_LP)
        | (NalCodec::Vvc, VVC_NAL_IDR_W_RADL | VVC_NAL_IDR_N_LP) => RapKind::Idr,
        (NalCodec::Hevc, HEVC_CRA_NUT) | (NalCodec::Vvc, VVC_NAL_CRA) => RapKind::Cra,
        _ => RapKind::Bla,
    }
}

/// Whether the access unit is a leading picture of the join point: an H.265
/// picture whose coded slices are all RASL (types 8, 9) — the pictures a CRA
/// or BLA leaves undecodable when decoding starts there (H.265 §3.126); for
/// the other codecs a picture that precedes the join point in output order,
/// `pts < rap_pts`.
pub fn is_leading_picture(
    codec: NalCodec,
    au: &[u8],
    pts: Option<i64>,
    rap_pts: Option<i64>,
) -> bool {
    match codec {
        NalCodec::Hevc => {
            let Ok(nals) = iter_length_prefixed_nals(au) else {
                return false;
            };
            let vcl: Vec<u8> = nals
                .iter()
                .filter_map(|nal| nal_unit_type(NalCodec::Hevc, nal))
                .filter(|&t| t < HEVC_FIRST_NON_VCL)
                .collect();
            !vcl.is_empty() && vcl.iter().all(|&t| t == HEVC_RASL_N || t == HEVC_RASL_R)
        }
        NalCodec::Avc | NalCodec::Vvc => match (pts, rap_pts) {
            (Some(p), Some(r)) => p < r,
            _ => false,
        },
    }
}

/// The fields of the first `recovery_point` SEI message in an H.264 SEI NAL
/// unit (header included), by the same walk as [`recovery_point_sei`].
pub fn avc_recovery_point(nal: &[u8]) -> Option<AvcRecoveryPoint> {
    if nal_unit_type(NalCodec::Avc, nal) != Some(AVC_NAL_SEI) {
        return None;
    }
    let (_, payload) = sei_messages(
        &nal[AVC_NAL_HEADER_LEN..],
        &mut crate::findings::Findings::new(),
    )
    .into_iter()
    .find(|(payload_type, _)| *payload_type == AVC_SEI_PAYLOAD_TYPE_RECOVERY_POINT)?;
    let mut r = BitReader::from_rbsp(&payload, "recovery_point").ok()?;
    let recovery_frame_cnt = u32::try_from(r.read_ue("recovery_frame_cnt").ok()?).ok()?;
    let exact_match = r.read_flag("exact_match_flag").ok()?;
    let broken_link = r.read_flag("broken_link_flag").ok()?;
    Some(AvcRecoveryPoint {
        recovery_frame_cnt,
        exact_match,
        broken_link,
    })
}

/// `rbsp_trailing_bits()` as one byte when byte-aligned: stop bit then zeros
/// (H.264 §7.3.2.11).
const SEI_RBSP_TRAILING_BYTE: u8 = 0x80;
const SEI_SIZE_ESCAPE_BYTE: u8 = 0xFF;
const HEVC_PREFIX_SEI_DEFAULT_TID_PLUS1: u8 = 1;

/// An HEVC prefix SEI NAL unit (2-byte header, the given `(payloadType,
/// payload)` messages, `rbsp_trailing_bits`, emulation prevention applied) —
/// ITU-T H.265 §7.3.5 / §7.4.2.
pub fn hevc_prefix_sei_nal(messages: &[(u32, &[u8])]) -> Vec<u8> {
    let mut rbsp = Vec::new();
    for (payload_type, payload) in messages {
        let mut remaining = *payload_type as usize;
        while remaining >= usize::from(SEI_SIZE_ESCAPE_BYTE) {
            rbsp.push(SEI_SIZE_ESCAPE_BYTE);
            remaining -= usize::from(SEI_SIZE_ESCAPE_BYTE);
        }
        rbsp.push(remaining as u8);
        let mut remaining = payload.len();
        while remaining >= usize::from(SEI_SIZE_ESCAPE_BYTE) {
            rbsp.push(SEI_SIZE_ESCAPE_BYTE);
            remaining -= usize::from(SEI_SIZE_ESCAPE_BYTE);
        }
        rbsp.push(remaining as u8);
        rbsp.extend_from_slice(payload);
    }
    rbsp.push(SEI_RBSP_TRAILING_BYTE);
    let escaped = crate::rbsp::escape(&rbsp);
    let mut nal = Vec::with_capacity(escaped.len() + HEVC_NAL_HEADER_LEN);
    nal.push(HEVC_PREFIX_SEI_NUT << HEVC_NAL_TYPE_SHIFT);
    nal.push(HEVC_PREFIX_SEI_DEFAULT_TID_PLUS1);
    nal.extend_from_slice(&escaped);
    nal
}

/// Read one `payloadType`/`payloadSize` varint at `*pos` of `rbsp`.
fn sei_varint(rbsp: &[u8], pos: &mut usize) -> Option<u32> {
    let mut v: u32 = 0;
    loop {
        let b = *rbsp.get(*pos)?;
        *pos += 1;
        v = v.checked_add(u32::from(b))?;
        if b != SEI_SIZE_ESCAPE_BYTE {
            return Some(v);
        }
    }
}

/// A borrowing walk of the [`sei_messages`] syntax, into `scratch` so a caller
/// that sees an SEI NAL on every access unit does not allocate a payload vector
/// per message. Yields `(payloadType, unescaped payload bytes)`; malformed tails
/// are reported through `findings` and stop the walk.
pub struct SeiMessages<'a, 'f> {
    rbsp: &'a [u8],
    pos: usize,
    findings: &'f mut crate::findings::Findings,
}

/// [`sei_messages`] with caller-owned unescape storage.
pub fn sei_messages_in<'a, 'f>(
    nal_body: &[u8],
    scratch: &'a mut Vec<u8>,
    findings: &'f mut crate::findings::Findings,
) -> SeiMessages<'a, 'f> {
    crate::rbsp::unescape_into(scratch, nal_body);
    SeiMessages {
        rbsp: scratch,
        pos: 0,
        findings,
    }
}

impl<'a, 'f> Iterator for SeiMessages<'a, 'f> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let rbsp = self.rbsp;
        if self.pos < rbsp.len()
            && !(self.pos + 1 == rbsp.len() && rbsp[self.pos] == SEI_RBSP_TRAILING_BYTE)
        {
            let Some(payload_type) = sei_varint(rbsp, &mut self.pos) else {
                self.findings
                    .push(crate::findings::ParseFinding::malformed_sei(self.pos));
                return None;
            };
            let Some(size) = sei_varint(rbsp, &mut self.pos) else {
                self.findings
                    .push(crate::findings::ParseFinding::malformed_sei(self.pos));
                return None;
            };
            let Some(end) = self
                .pos
                .checked_add(size as usize)
                .filter(|&e| e <= rbsp.len())
            else {
                self.findings
                    .push(crate::findings::ParseFinding::malformed_sei(self.pos));
                return None;
            };
            let payload = &rbsp[self.pos..end];
            self.pos = end;
            Some((payload_type, payload))
        } else {
            None
        }
    }
}

/// The `sei_message()`s of one SEI NAL body (the bytes after the NAL header),
/// as `(payloadType, unescaped payload bytes)` — ITU-T H.264 §7.3.2.3.1 /
/// H.265 §7.3.5 (identical `payloadType`/`payloadSize` coding). Stops at the
/// first truncated message or at `rbsp_trailing_bits`, keeping what was read,
/// so a malformed SEI yields fewer messages rather than an error; the bytes the
/// walk could not reach are reported through `findings` rather than dropped
/// silently.
pub fn sei_messages(
    nal_body: &[u8],
    findings: &mut crate::findings::Findings,
) -> Vec<(u32, Vec<u8>)> {
    sei_messages_in(nal_body, &mut Vec::new(), findings)
        .map(|(payload_type, payload)| (payload_type, payload.to_vec()))
        .collect()
}

/// Whether an access unit is a random-access point (RAP) — the segmentation
/// anchor signal — for `codec`.
///
/// - **HEVC / VVC**: identical to [`access_unit_is_keyframe`] (any IRAP NAL —
///   HEVC's IRAP range already covers the open-GOP CRA/BLA types, so no
///   extra signal is needed).
/// - **AVC**: broadcast H.264 is frequently open-GOP (issue #595): an AVC
///   access unit is a RAP when it contains ANY of:
///   1. an IDR NAL (type 5) — unchanged closed-GOP behaviour;
///   2. a `recovery_point` SEI ([`recovery_point_sei`]) — the spec-correct
///      open-GOP RAP signal (ITU-T H.264 Annex D.1.7/D.2.7); or
///   3. an SPS (type 7) — a pragmatic open-GOP fallback for streams that open
///      a GOP with SPS/PPS + a non-IDR I-slice but omit the recovery-point
///      SEI: a GOP-opening SPS in a broadcast video ES reliably marks a RAP
///      in practice.
///
///   Segments cut on case 2 or 3 open on a non-IDR access unit — correct for
///   open-GOP decode and DASH-IF/CMAF-acceptable, but not a "closed GOP"
///   clean random-access point in the strict ISO/IEC 14496-12:2026 sync-sample
///   sense.
///
/// Case 3 additionally requires the access unit to carry an **I-slice**: some
/// hardware encoders (`x264 --repeat-headers` on every IDR is fine, but many IP
/// cameras and SoCs repeat the SPS on *every* picture), so an SPS alone does not
/// mark a boundary. Unfixed, every access unit of such a stream was reported as
/// a RAP, and a segmenter cut segments that start on a P/B frame and cannot be
/// decoded independently (r04-W23).
pub fn access_unit_is_rap(codec: NalCodec, au: &[u8], length_prefixed: bool) -> bool {
    match codec {
        NalCodec::Hevc | NalCodec::Vvc => access_unit_is_keyframe(codec, au, length_prefixed),
        NalCodec::Avc => {
            let is_rap_nal =
                |nal: &[u8]| is_keyframe_nal(NalCodec::Avc, nal) || recovery_point_sei(nal);
            let mut has_sps = false;
            let mut has_i_slice = false;
            let mut scan = |nal: &[u8]| {
                if nal_unit_type(NalCodec::Avc, nal) == Some(AVC_NAL_SPS) {
                    has_sps = true;
                }
                if avc_is_i_slice(nal) {
                    has_i_slice = true;
                }
                is_rap_nal(nal)
            };
            let direct = if length_prefixed {
                match iter_length_prefixed_nals(au) {
                    Ok(nals) => nals.iter().any(|nal| scan(nal)),
                    Err(_) => false,
                }
            } else {
                iter_annexb_nals(au).any(scan)
            };
            // Case 3: an SPS is only a RAP marker when the picture it opens is
            // actually an I-slice.
            direct || (has_sps && has_i_slice)
        }
    }
}

/// Escaped bytes after the NAL header that [`avc_is_i_slice`] unescapes:
/// enough for its two `ue(v)`s whatever they hold (see there).
const SLICE_HEADER_PREFIX: usize = 32;

/// `slice_type` values repeat every 5 in Table 7-6: 0..=4 then 5..=9.
const SLICE_TYPE_COUNT: u64 = 5;
/// `slice_type` of an I slice (Table 7-6).
const SLICE_TYPE_I: u64 = 2;
/// `slice_type` of an SI slice (Table 7-6).
const SLICE_TYPE_SI: u64 = 4;

/// Whether an AVC NAL is an I-slice (or SI-slice) — `slice_type` 2 or 7 modulo
/// 5, ITU-T H.264 §7.4.3 Table 7-6.
///
/// `slice_type` is the second `ue(v)` of the slice header (§7.3.3): the first is
/// `first_mb_in_slice`. Both are read from the RBSP after the 1-byte NAL header,
/// with `emulation_prevention_three_byte` removed (§7.4.1).
fn avc_is_i_slice(nal: &[u8]) -> bool {
    if !matches!(nal_unit_type(NalCodec::Avc, nal), Some(t) if (1..=AVC_NAL_IDR).contains(&t)) {
        return false;
    }
    // `with_unescape` both skips the 1-byte NAL header and strips
    // `emulation_prevention_three_byte` (§7.4.1), which is what the slice
    // header's `ue(v)`s are read from.
    //
    // Only the first `SLICE_HEADER_PREFIX` bytes are unescaped, not the whole
    // slice (a copy of every picture, per access unit). `read_ue` gives up
    // after 33 zero bits and otherwise reads at most 65 bits, so the two
    // `ue(v)`s never look past bit 130 (17 RBSP bytes). 32 escaped bytes
    // unescape to at least 22 (at most one `emulation_prevention_three_byte`
    // per three bytes), and the RBSP of a prefix is a prefix of the RBSP, so
    // the answer is the same as unescaping all of it.
    let Ok(mut r) = BitReader::with_unescape_prefix(
        &nal[1..nal.len().min(1 + SLICE_HEADER_PREFIX)],
        "AVC slice header",
    ) else {
        return false;
    };
    // first_mb_in_slice(ue), then slice_type(ue).
    if r.read_ue("first_mb_in_slice").is_err() {
        return false;
    }
    match r.read_ue("slice_type") {
        // Table 7-6: 2 = I, 4 = SI (values 5..=9 repeat those modulo 5).
        Ok(v) => matches!(v % SLICE_TYPE_COUNT, SLICE_TYPE_I | SLICE_TYPE_SI),
        Err(_) => false,
    }
}

// ── ATSC A/53 caption SEI (issue #599) ──────────────────────────────────────

/// SEI `payloadType` for `user_data_registered_itu_t_t35` — ITU-T H.264 Annex D
/// Table D-1 (syntax D.1.6, semantics D.2.6) / ITU-T H.265 Annex D (same
/// registry: the SEI `payloadType` namespace is shared across H.264/H.265/H.266).
pub(crate) const SEI_PAYLOAD_TYPE_USER_DATA_REGISTERED_ITU_T_T35: u32 = 4;

/// `itu_t_t35_country_code` for the United States (ITU-T T.35 country code
/// table) — the fixed first byte of an ATSC caption SEI payload.
pub(crate) const ITU_T_T35_COUNTRY_CODE_USA: u8 = 0xB5;

/// `itu_t_t35_country_code` for China: GY/T 270-2013 clause 6.3.3 Table 6
/// carries the same `GA94` `DVB1_data()` caption payload in an H.264 SEI whose
/// T.35 country code is the fixed value `0x26` (provider code `0x0031`,
/// `user_identifier` `0x47413934`, `user_data_type_code` `0x03`).
const ITU_T_T35_COUNTRY_CODE_CHINA: u8 = 0x26;

/// `itu_t_t35_provider_code` identifying ATSC as the T.35 payload provider
/// (registered with the SMPTE RA). Well-established industry convention for
/// H.264/H.265 caption SEI; ATSC
/// A/53 Part 4 itself only specifies the MPEG-2 `user_data()` embedding
/// (§6.2.2/§6.2.3, no ITU-T T.35 wrapper — MPEG-2 has no SEI mechanism), so
/// this and the two constants below are the H.264/H.265 SEI-specific framing
/// that carries the same `ATSC_user_data()` payload (Table 6.7/6.8) inside it.
pub(crate) const ATSC_T35_PROVIDER_CODE: u16 = 0x0031;

/// `user_identifier` selecting `ATSC_user_data()` — ATSC A/53 Part 4 §6.2.3
/// Table 6.7, value `0x47413934` (`"GA94"`).
pub(crate) const ATSC_USER_IDENTIFIER_GA94: u32 = 0x4741_3934;

/// `user_data_type_code` selecting `MPEG_cc_data()` (i.e. `cc_data()` plus a
/// trailing `marker_bits` byte) — ATSC A/53 Part 4 §6.2.3 Table 6.9/6.10.
const ATSC_USER_DATA_TYPE_CODE_CC_DATA: u8 = 0x03;

/// Offset of `itu_t_t35_provider_code` in the T.35 header.
const ATSC_T35_PROVIDER_CODE_OFFSET: usize = 1;
/// Offset of `user_identifier` in the T.35 header.
const ATSC_T35_USER_IDENTIFIER_OFFSET: usize = 3;

/// Length in bytes of the T.35/ATSC header preceding `MPEG_cc_data()`:
/// `itu_t_t35_country_code`(1) + `itu_t_t35_provider_code`(2) +
/// `user_identifier`(4) + `user_data_type_code`(1).
const ATSC_T35_HEADER_LEN: usize = 8;

/// Whether `nal` is a SEI NAL unit for `codec` (AVC type 6; HEVC prefix/suffix
/// types 39/40). VVC has no caption SEI convention defined here, so it never
/// matches.
pub(crate) fn is_sei_nal(codec: NalCodec, nal: &[u8]) -> bool {
    match codec {
        NalCodec::Avc => nal_unit_type(codec, nal) == Some(AVC_NAL_SEI),
        NalCodec::Hevc => matches!(
            nal_unit_type(codec, nal),
            Some(HEVC_PREFIX_SEI_NUT) | Some(HEVC_SUFFIX_SEI_NUT)
        ),
        NalCodec::Vvc => false,
    }
}

/// If `payload` (one SEI message's `sei_payload()` bytes, already
/// EBSP-unescaped) is an ATSC A/53 caption SEI — `itu_t_t35_country_code`
/// 0xB5, provider 0x0031, `user_identifier` "GA94", `user_data_type_code`
/// 0x03 (§6.2.3 Tables 6.7-6.10) — append its `MPEG_cc_data()` bytes
/// (`cc_data()` + trailing `marker_bits`, sized from the `cc_count` in the
/// embedded `cc_data()` header) to `out`. Anything else — wrong signature,
/// too short, or a declared `cc_count` that doesn't fit in the payload — is
/// silently ignored: SEI is non-VCL, so a message that doesn't match is
/// simply not a recognised caption carrier rather than an error.
fn append_if_atsc_cc_data(payload: &[u8], out: &mut Vec<u8>) {
    if payload.len() < ATSC_T35_HEADER_LEN {
        return;
    }
    if payload[0] != ITU_T_T35_COUNTRY_CODE_USA && payload[0] != ITU_T_T35_COUNTRY_CODE_CHINA {
        return;
    }
    let Ok(provider_code) =
        Reader::at(payload, ATSC_T35_PROVIDER_CODE_OFFSET).u16("ATSC T.35 header")
    else {
        return;
    };
    if provider_code != ATSC_T35_PROVIDER_CODE {
        return;
    }
    let Ok(user_identifier) =
        Reader::at(payload, ATSC_T35_USER_IDENTIFIER_OFFSET).u32("ATSC T.35 header")
    else {
        return;
    };
    if user_identifier != ATSC_USER_IDENTIFIER_GA94 {
        return;
    }
    if payload[ATSC_T35_HEADER_LEN - 1] != ATSC_USER_DATA_TYPE_CODE_CC_DATA {
        return;
    }
    let cc = &payload[ATSC_T35_HEADER_LEN..];
    // cc_data() header (ETSI TS 101 154 Table B.9): byte0 low 5 bits = cc_count,
    // byte1 reserved; cc_count triplets of 3 bytes each; 1 trailing marker byte.
    const CC_DATA_HEADER_LEN: usize = 2;
    const CC_TRIPLET_LEN: usize = 3;
    const CC_DATA_MARKER_LEN: usize = 1;
    const CC_COUNT_MASK: u8 = 0x1F;
    if cc.len() < CC_DATA_HEADER_LEN {
        return;
    }
    let cc_count = usize::from(cc[0] & CC_COUNT_MASK);
    let total = CC_DATA_HEADER_LEN + cc_count * CC_TRIPLET_LEN + CC_DATA_MARKER_LEN;
    if cc.len() < total {
        return;
    }
    out.extend_from_slice(&cc[..total]);
}

/// Walk every `sei_message()` in one SEI NAL (§7.3.2.3 `sei_rbsp()` for AVC;
/// the equivalent HEVC/H.265 Annex D grammar), appending the `MPEG_cc_data()`
/// bytes of any ATSC A/53 caption message ([`append_if_atsc_cc_data`]) found
/// to `out`, in the order they appear in the NAL.
///
/// Reuses the `payloadType`/`payloadSize` varint walk and EBSP-unescape from
/// [`recovery_point_sei`] (issue #595) — real broadcast SEI NALs commonly pack
/// several `sei_message()`s (e.g. `buffering_period`/`pic_timing`/caption)
/// into one NAL, so every message is checked. Stops silently (no panic) on a
/// truncated or malformed NAL, matching that function's convention.
fn append_atsc_cc_data_from_sei_nal(
    codec: NalCodec,
    nal: &[u8],
    out: &mut Vec<u8>,
    findings: &mut crate::findings::Findings,
) {
    if !is_sei_nal(codec, nal) {
        return;
    }
    let body = codec.header_len();
    let mut bytes = EbspBytes::new(&nal[body..]).peekable();
    loop {
        let Some(payload_type) = read_sei_varint(&mut bytes) else {
            findings.push(crate::findings::ParseFinding::malformed_sei(body));
            return;
        };
        let Some(payload_size) = read_sei_varint(&mut bytes) else {
            findings.push(crate::findings::ParseFinding::malformed_sei(body));
            return;
        };
        let payload_size = payload_size as usize;
        if payload_type == SEI_PAYLOAD_TYPE_USER_DATA_REGISTERED_ITU_T_T35 {
            let payload: Vec<u8> = (&mut bytes).take(payload_size).collect();
            if payload.len() != payload_size {
                // Truncated mid-payload: no more bytes to find further
                // messages either.
                findings.push(crate::findings::ParseFinding::malformed_sei(body));
                return;
            }
            append_if_atsc_cc_data(&payload, out);
        } else {
            for _ in 0..payload_size {
                if bytes.next().is_none() {
                    findings.push(crate::findings::ParseFinding::malformed_sei(body));
                    return;
                }
            }
        }
        // No more sei_message()s to try (whatever remains, if anything, is
        // rbsp_trailing_bits).
        if bytes.peek().is_none() {
            return;
        }
    }
}

/// Extract every ATSC A/53 caption SEI's `MPEG_cc_data()` bytes from an access
/// unit, concatenated in AU order (issue #599).
///
/// `au` is one access unit — a 4-byte **length-prefixed** buffer when
/// `length_prefixed` is `true` (the form a length-prefixed access unit
/// uses for AVC/HEVC), otherwise an **Annex B** byte stream. Walks every NAL,
/// finds each `user_data_registered_itu_t_t35` SEI message (H.264 type 6 /
/// HEVC prefix/suffix types 39/40, `payloadType` 4) matching the ATSC A/53
/// signature (§6.2.3: country 0xB5, provider 0x0031, `user_identifier`
/// "GA94", `user_data_type_code` 0x03), and appends its `MPEG_cc_data()`
/// bytes — ready to feed straight into [`cc_data::CcData::parse`](https://docs.rs/cc-data)
/// (the crate `timed-metadata`'s `Cea608CueExtractor`/`Cea708CueExtractor`
/// consume) exactly as the PES-carried `cc_data()` path does.
///
/// Non-caption SEI messages (`recovery_point`, `pic_timing`,
/// `buffering_period`, …) and non-SEI NALs are ignored. A malformed
/// length-prefixed buffer, an empty AU, or an AU with no caption SEI all
/// yield an empty `Vec` rather than an error — "no captions in this AU" is
/// the expected common case, not a failure. VVC always yields empty: no
/// caption SEI convention is defined for it here.
pub fn caption_cc_data(
    codec: NalCodec,
    au: &[u8],
    length_prefixed: bool,
    findings: &mut crate::findings::Findings,
) -> Vec<u8> {
    let mut out = Vec::new();
    if length_prefixed {
        match iter_length_prefixed_nals(au) {
            Ok(nals) => {
                for nal in nals {
                    append_atsc_cc_data_from_sei_nal(codec, nal, &mut out, findings);
                }
            }
            Err(_) => findings.push(crate::findings::ParseFinding::access_unit(0)),
        }
    } else {
        for nal in iter_annexb_nals(au) {
            append_atsc_cc_data_from_sei_nal(codec, nal, &mut out, findings);
        }
    }
    out
}

// ── Parameter-set validation ─────────────────────────────────────────────────

/// HEVC `VPS_NUT` `nal_unit_type` — ITU-T H.265 Table 7-1.
pub const HEVC_VPS_NUT: u8 = 32;
/// HEVC `SPS_NUT` `nal_unit_type` — ITU-T H.265 Table 7-1.
pub const HEVC_SPS_NUT: u8 = 33;
/// HEVC `PPS_NUT` `nal_unit_type` — ITU-T H.265 Table 7-1.
pub const HEVC_PPS_NUT: u8 = 34;

/// Largest parameter-set NAL a decoder configuration record can carry: the
/// per-NAL length field is `unsigned int(16)` in both
/// `AVCDecoderConfigurationRecord` (`sequenceParameterSetLength` /
/// `pictureParameterSetLength`, ISO/IEC 14496-15:2017 §5.3.3.1.2) and
/// `HEVCDecoderConfigurationRecord` (`nalUnitLength`, §8.3.3.1.2). A longer
/// "parameter set" cannot be serialized into an `avcC`/`hvcC`.
pub const MAX_PARAMETER_SET_LEN: usize = u16::MAX as usize;
/// `forbidden_zero_bit` of the first NAL-header byte, H.264 §7.3.1 and H.265
/// §7.3.1.2 — must be 0 in a conforming NAL unit.
const NAL_FORBIDDEN_BIT_MASK: u8 = 0x80;
/// H.265 NAL header byte 1 low 3 bits: `nuh_temporal_id_plus1`, which shall
/// not be 0 (ITU-T H.265 §7.4.2.2).
#[cfg(any(feature = "hevc", feature = "vvc"))]
const HEVC_TEMPORAL_ID_PLUS1_MASK: u8 = 0x07;
/// Shortest AVC NAL that can carry a body: the 1-byte NAL header plus at
/// least one body byte.
#[cfg(feature = "h264")]
const AVC_NAL_MIN_LEN: usize = AVC_NAL_HEADER_LEN + 1;
/// Shortest HEVC NAL that can carry a parameter set: the 2-byte NAL header
/// plus at least one body byte.
#[cfg(feature = "hevc")]
const HEVC_NAL_MIN_LEN: usize = HEVC_NAL_HEADER_LEN + 1;

/// Which parameter set a NAL unit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParameterSetKind {
    Vps,
    Sps,
    Pps,
}

/// The parameter-set kind of `nal`'s own `nal_unit_type` for `codec`, `None`
/// for any other NAL unit (AVC has no VPS).
pub(crate) fn parameter_set_kind(codec: NalCodec, nal: &[u8]) -> Option<ParameterSetKind> {
    let nal_type = nal_unit_type(codec, nal)?;
    match codec {
        NalCodec::Avc => match nal_type {
            AVC_NAL_SPS => Some(ParameterSetKind::Sps),
            AVC_NAL_PPS => Some(ParameterSetKind::Pps),
            _ => None,
        },
        NalCodec::Hevc => match nal_type {
            HEVC_VPS_NUT => Some(ParameterSetKind::Vps),
            HEVC_SPS_NUT => Some(ParameterSetKind::Sps),
            HEVC_PPS_NUT => Some(ParameterSetKind::Pps),
            _ => None,
        },
        #[cfg(feature = "vvc")]
        NalCodec::Vvc => match nal_type {
            VVC_NAL_VPS => Some(ParameterSetKind::Vps),
            VVC_NAL_SPS => Some(ParameterSetKind::Sps),
            VVC_NAL_PPS => Some(ParameterSetKind::Pps),
            _ => None,
        },
        #[cfg(not(feature = "vvc"))]
        NalCodec::Vvc => None,
    }
}

/// Whether `nal` (a whole NAL unit including its header, as yielded by
/// `iter_annexb_nals`) is a parameter set (AVC SPS/PPS; HEVC VPS/SPS/PPS, by
/// its own `nal_unit_type`) that a decoder configuration may be built from.
///
/// Damaged input regularly yields a NAL whose first byte *looks like* an
/// SPS/PPS header but whose body is garbage that runs to the end of the access
/// unit (an 85 704-byte "SPS" was observed). Such a set must not become a
/// track's config: it can overflow the record's `u16` length field, so the
/// resulting `avcC`/`hvcC` could not be serialized at all. A valid set is
///
/// * non-empty and no longer than [`MAX_PARAMETER_SET_LEN`];
/// * a parameter-set `nal_unit_type` with a clear `forbidden_zero_bit` (and,
///   for HEVC, a non-zero `nuh_temporal_id_plus1`);
/// * terminated by an RBSP stop bit — the last byte of any NAL is non-zero
///   (H.264 §7.4.1.1 / H.265 §7.4.2: `trailing_zero_8bits` are not part of
///   the NAL unit); and
/// * for an SPS, one the SPS decoder parses to non-zero geometry.
///
/// Only [`NalCodec::Avc`] and [`NalCodec::Hevc`] have parameter-set records;
/// any other codec, and any other `nal_unit_type`, yields `false`.
pub fn parameter_set_is_valid(codec: NalCodec, nal: &[u8]) -> bool {
    let (Some(&first), Some(&last)) = (nal.first(), nal.last()) else {
        return false;
    };
    let kind = parameter_set_kind(codec, nal);
    if kind.is_none()
        || nal.len() > MAX_PARAMETER_SET_LEN
        || last == 0
        || first & NAL_FORBIDDEN_BIT_MASK != 0
    {
        return false;
    }
    #[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
    let is_sps = kind == Some(ParameterSetKind::Sps);
    match codec {
        #[cfg(feature = "h264")]
        NalCodec::Avc => {
            nal.len() >= AVC_NAL_MIN_LEN
                && (!is_sps
                    || crate::sps::decode_avc_sps(nal)
                        .is_ok_and(|i| i.width() > 0 && i.height() > 0))
        }
        #[cfg(feature = "hevc")]
        NalCodec::Hevc => {
            nal.len() >= HEVC_NAL_MIN_LEN
                && nal[1] & HEVC_TEMPORAL_ID_PLUS1_MASK != 0
                && (!is_sps
                    || crate::sps::decode_hevc_sps(nal)
                        .is_ok_and(|i| i.width() > 0 && i.height() > 0))
        }
        #[cfg(feature = "vvc")]
        NalCodec::Vvc => {
            nal.len() >= VVC_NAL_MIN_LEN
                && nal[1] & HEVC_TEMPORAL_ID_PLUS1_MASK != 0
                && (!is_sps
                    || crate::sps::decode_vvc_sps(nal)
                        .is_ok_and(|i| i.width() > 0 && i.height() > 0))
        }
        #[cfg(not(all(feature = "h264", feature = "hevc", feature = "vvc")))]
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pps_id_is_the_whole_ue_for_both_codecs() {
        let avc_in_range = [0x68, 0x0A, 0x80];
        assert_eq!(
            pps_pic_parameter_set_id(NalCodec::Avc, &avc_in_range),
            Some(20)
        );
        let avc_wide = [0x68, 0x00, 0x96, 0x80];
        assert_eq!(
            pps_pic_parameter_set_id(NalCodec::Avc, &avc_wide),
            Some(300)
        );
        let hevc_wide = [0x44, 0x01, 0x00, 0x96, 0x80];
        assert_eq!(
            pps_pic_parameter_set_id(NalCodec::Hevc, &hevc_wide),
            Some(300)
        );
    }

    #[test]
    fn pps_id_is_none_when_it_does_not_decode_or_the_codec_has_none() {
        assert_eq!(pps_pic_parameter_set_id(NalCodec::Avc, &[0x68]), None);
        assert_eq!(pps_pic_parameter_set_id(NalCodec::Avc, &[0x68, 0x00]), None);
        assert_eq!(
            pps_pic_parameter_set_id(NalCodec::Vvc, &[0x00, 0x41, 0x80]),
            None
        );
    }
    use crate::findings::Findings;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn sei_varint_overflow_is_none_not_a_panic() {
        // 0xFF * (u32::MAX / 255 + 1) exceeds u32::MAX before any terminator.
        let run = (u32::MAX / 255) as usize + 2;
        let mut it = core::iter::repeat_n(0xFFu8, run).chain(core::iter::once(0));
        assert_eq!(super::read_sei_varint(&mut it), None);
        let mut ok = [0xFFu8, 0xFF, 0x03].into_iter();
        assert_eq!(super::read_sei_varint(&mut ok), Some(513));
    }

    #[test]
    fn avc_nal_type_extraction() {
        // AVC SPS header byte: forbidden_zero(0) nal_ref_idc(11) type(00111=7).
        assert_eq!(nal_unit_type(NalCodec::Avc, &[0x67, 0x42]), Some(7));
        // AVC IDR slice: type 5 (00101), nal_ref_idc 11 → 0x65.
        assert_eq!(nal_unit_type(NalCodec::Avc, &[0x65, 0x88]), Some(5));
        assert!(is_keyframe_nal(NalCodec::Avc, &[0x65, 0x88]));
        assert!(!is_keyframe_nal(NalCodec::Avc, &[0x67, 0x42])); // SPS is not VCL keyframe
        // Non-IDR slice type 1 (0x41) is not a keyframe.
        assert!(!is_keyframe_nal(NalCodec::Avc, &[0x41, 0x9a]));
        // Empty slice → None / false.
        assert_eq!(nal_unit_type(NalCodec::Avc, &[]), None);
        assert!(!is_keyframe_nal(NalCodec::Avc, &[]));
    }

    #[test]
    fn hevc_nal_type_extraction() {
        // HEVC 2-byte header. type = (byte0 >> 1) & 0x3f.
        // SPS = 33 → byte0 = 33<<1 = 0x42.
        assert_eq!(nal_unit_type(NalCodec::Hevc, &[0x42, 0x01]), Some(33));
        assert!(!is_keyframe_nal(NalCodec::Hevc, &[0x42, 0x01]));
        // IDR_W_RADL = 19 → 0x26; IDR_N_LP = 20 → 0x28.
        assert_eq!(nal_unit_type(NalCodec::Hevc, &[0x26, 0x01]), Some(19));
        assert_eq!(nal_unit_type(NalCodec::Hevc, &[0x28, 0x01]), Some(20));
        assert!(is_keyframe_nal(NalCodec::Hevc, &[0x26, 0x01]));
        assert!(is_keyframe_nal(NalCodec::Hevc, &[0x28, 0x01]));
        // TRAIL_R = 1 → 0x02 is not IRAP.
        assert_eq!(nal_unit_type(NalCodec::Hevc, &[0x02, 0x01]), Some(1));
        assert!(!is_keyframe_nal(NalCodec::Hevc, &[0x02, 0x01]));
        // A 1-byte slice is too short for HEVC's 2-byte header.
        assert_eq!(nal_unit_type(NalCodec::Hevc, &[0x26]), None);
    }

    #[test]
    fn vvc_nal_type_extraction() {
        // VVC 2-byte header. type = (byte1 >> 3) & 0x1f.
        // A real vvenc SPS NAL header pair is [0x00, byte1] with type SPS=15 →
        // byte1 = 15<<3 = 0x78.
        assert_eq!(nal_unit_type(NalCodec::Vvc, &[0x00, 0x78]), Some(15));
        assert!(!is_keyframe_nal(NalCodec::Vvc, &[0x00, 0x78]));
        // IDR_W_RADL = 7 → byte1 = 7<<3 = 0x38; IDR_N_LP = 8 → 0x40; CRA = 9 → 0x48.
        assert_eq!(nal_unit_type(NalCodec::Vvc, &[0x00, 0x38]), Some(7));
        assert_eq!(nal_unit_type(NalCodec::Vvc, &[0x00, 0x40]), Some(8));
        assert_eq!(nal_unit_type(NalCodec::Vvc, &[0x00, 0x48]), Some(9));
        assert!(is_keyframe_nal(NalCodec::Vvc, &[0x00, 0x38]));
        assert!(is_keyframe_nal(NalCodec::Vvc, &[0x00, 0x40]));
        assert!(is_keyframe_nal(NalCodec::Vvc, &[0x00, 0x48]));
        // TRAIL = 0 → byte1 = 0x00 is not IRAP.
        assert!(!is_keyframe_nal(NalCodec::Vvc, &[0x00, 0x00]));
    }

    #[test]
    fn vvc_idr_detection_covers_types_seven_and_eight_and_excludes_cra() {
        assert!(is_idr_nal(NalCodec::Vvc, &[0x00, 7 << 3]));
        assert!(is_idr_nal(NalCodec::Vvc, &[0x00, 8 << 3]));
        assert!(
            !is_idr_nal(NalCodec::Vvc, &[0x00, 9 << 3]),
            "CRA is a keyframe but not an IDR"
        );
        assert!(is_keyframe_nal(NalCodec::Vvc, &[0x00, 9 << 3]));
        assert!(!is_idr_nal(NalCodec::Vvc, &[0x00, 1 << 3]));
    }

    #[test]
    fn access_unit_annexb_and_length_prefixed_agree() {
        // Annex B AU: SPS (67) + non-IDR slice (41) → no keyframe.
        let non_kf = [0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x00, 0x01, 0x41, 0x9a];
        assert!(!access_unit_is_keyframe(NalCodec::Avc, &non_kf, false));
        // Annex B AU: SPS (67) + IDR slice (65) → keyframe.
        let kf = [0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x00, 0x01, 0x65, 0x88];
        assert!(access_unit_is_keyframe(NalCodec::Avc, &kf, false));

        // Length-prefixed form of the same AUs yields the same verdict.
        let lp_non_kf = crate::annexb::annexb_to_length_prefixed(&non_kf);
        let lp_kf = crate::annexb::annexb_to_length_prefixed(&kf);
        assert!(!access_unit_is_keyframe(NalCodec::Avc, &lp_non_kf, true));
        assert!(access_unit_is_keyframe(NalCodec::Avc, &lp_kf, true));
    }

    #[test]
    fn malformed_length_prefixed_is_not_keyframe() {
        // Declares a 99-byte NAL in a 6-byte buffer.
        let lp = [0x00, 0x00, 0x00, 0x63, 0x65, 0x88];
        assert!(!access_unit_is_keyframe(NalCodec::Avc, &lp, true));
    }

    #[test]
    fn nal_codec_display() {
        assert_eq!(NalCodec::Avc.to_string(), "AVC");
        assert_eq!(NalCodec::Hevc.to_string(), "HEVC");
        assert_eq!(NalCodec::Vvc.to_string(), "VVC");
    }

    // ── Open-GOP RAP detection (issue #595) ─────────────────────────────────

    #[test]
    fn recovery_point_sei_matches_payload_type_6() {
        // SEI NAL: header(0x06), payloadType=6 (recovery_point), payloadSize=0.
        let nal = [0x06, 0x06, 0x00];
        assert!(recovery_point_sei(&nal));
    }

    #[test]
    fn other_sei_payload_type_is_not_recovery_point() {
        // SEI NAL: header(0x06), payloadType=1 (pic_timing), payloadSize=0.
        let nal = [0x06, 0x01, 0x00];
        assert!(!recovery_point_sei(&nal));
    }

    #[test]
    fn recovery_point_sei_found_among_multiple_messages() {
        // One SEI NAL packing buffering_period(0, size 1, payload 0xAA), then
        // recovery_point(6, size 0) — matches real broadcast streams that pack
        // several sei_message()s into a single NAL.
        let nal = [0x06, 0x00, 0x01, 0xAA, 0x06, 0x00];
        assert!(recovery_point_sei(&nal));
    }

    #[test]
    fn recovery_point_sei_rejects_non_sei_nal() {
        // An SPS (type 7), not a SEI (type 6).
        let nal = [0x67, 0x42, 0x00];
        assert!(!recovery_point_sei(&nal));
        // Too short to even carry a payloadType byte.
        let short_sei = [0x06];
        assert!(!recovery_point_sei(&short_sei));
    }

    #[test]
    fn recovery_point_sei_unescapes_emulation_prevention() {
        // payloadSize's 0xFF-run byte is followed by an emulation-prevention
        // triplet (00 00 03) that must collapse to (00 00) before summing.
        // payloadType=6, payloadSize = 0xFF + 0x00 = 255 (leading run byte
        // 0xFF, terminator 0x00 straight after — no EPB needed for the size
        // itself, but the EPB in the trailing zero run must still unescape
        // correctly for later bytes to align). Use a simpler direct check:
        // a `00 00 03 00` sequence inside the payload must not desync the
        // byte count used to find the *next* message.
        let nal = [
            0x06, // SEI NAL header
            0x00, 0x02, 0x00, 0x00,
            0x03, // buffering_period: type 0, size 2, payload [00 00] (EPB'd as 00 00 03)
            0x06, 0x00, // recovery_point: type 6, size 0
        ];
        assert!(recovery_point_sei(&nal));
    }

    #[test]
    fn access_unit_is_rap_recognises_open_gop_signals() {
        // AVC AU with SPS(7) + PPS(8) + non-IDR I-slice(1), no IDR at all: the
        // SPS-present fallback marks it a RAP.
        // 0xB0 = first_mb_in_slice ue(0), slice_type ue(2) = I (§7.4.3 Table 7-6).
        let sps_led = [
            0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x0A, // SPS
            0x00, 0x00, 0x01, 0x68, 0xCE, 0x3C, 0x80, // PPS
            0x00, 0x00, 0x01, 0x41, 0xB0, // non-IDR I-slice
        ];
        assert!(access_unit_is_rap(NalCodec::Avc, &sps_led, false));
        // The strict IDR-only helper does NOT consider this a keyframe —
        // proves the two helpers now diverge for open-GOP input.
        assert!(!access_unit_is_keyframe(NalCodec::Avc, &sps_led, false));

        // AVC AU with only a recovery-point SEI + non-IDR slice (no SPS in
        // this AU — e.g. SPS was only sent once at stream start): still a RAP.
        // The SEI NAL ends with the `rbsp_trailing_bits` stop-bit byte (0x80)
        // — a real `sei_rbsp()` always does, and `iter_annexb_nals` strips
        // trailing `zero_byte` padding, so a NAL ending in the `payloadSize`
        // byte's `0x00` would otherwise be (correctly) trimmed away.
        let sei_led = [
            0x00, 0x00, 0x01, 0x06, 0x06, 0x00, 0x80, // SEI: recovery_point, size 0
            0x00, 0x00, 0x01, 0x41, 0x9A, // non-IDR slice
        ];
        assert!(access_unit_is_rap(NalCodec::Avc, &sei_led, false));
        assert!(!access_unit_is_keyframe(NalCodec::Avc, &sei_led, false));

        // A plain non-IDR AU with neither signal is not a RAP.
        let plain = [0x00, 0x00, 0x01, 0x41, 0x9A];
        assert!(!access_unit_is_rap(NalCodec::Avc, &plain, false));

        // IDR-only AU is still recognised (closed-GOP behaviour unchanged).
        let idr = [0x00, 0x00, 0x01, 0x65, 0x88];
        assert!(access_unit_is_rap(NalCodec::Avc, &idr, false));
        assert!(access_unit_is_keyframe(NalCodec::Avc, &idr, false));
    }

    /// r04-W23: an SPS alone must not mark a RAP. Hardware encoders and IP
    /// cameras commonly repeat SPS/PPS on *every* access unit, so the SPS
    /// fallback additionally requires the picture to be an I-slice. Unfixed,
    /// every access unit of such a stream was reported as a RAP and a segmenter
    /// cut segments starting on a P/B frame.
    #[test]
    fn sps_without_an_i_slice_is_not_a_rap() {
        // SPS + PPS + a P-slice (0x9A: first_mb_in_slice 0, slice_type ue(5) → 5 % 5 = 0 = P).
        let p_slice = [
            0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x0A, // SPS repeated on this picture
            0x00, 0x00, 0x01, 0x68, 0xCE, 0x3C, 0x80, // PPS
            0x00, 0x00, 0x01, 0x41, 0x9A, // non-IDR P-slice
        ];
        assert!(
            !avc_is_i_slice(&[0x41, 0x9A]),
            "0x9A must parse as a P-slice"
        );
        assert!(
            !access_unit_is_rap(NalCodec::Avc, &p_slice, false),
            "SPS on a P picture must not be a RAP"
        );
        // A B-slice (slice_type 1, encoded `010`) is likewise not a RAP.
        let b_slice = [
            0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x0A, 0x00, 0x00, 0x01, 0x41,
            0x40, // 0x40 = ue(0), ue(1) = B
        ];
        assert!(!access_unit_is_rap(NalCodec::Avc, &b_slice, false));
        // The same AU with an I-slice *is* a RAP.
        let i_slice = [
            0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x0A, 0x00, 0x00, 0x01, 0x41, 0xB0,
        ];
        assert!(access_unit_is_rap(NalCodec::Avc, &i_slice, false));
    }

    /// The I-slice reader must handle all five `slice_type` values and the
    /// length-prefixed framing, and must not panic on a truncated slice header.
    #[test]
    fn avc_i_slice_detection_covers_the_slice_types() {
        // The first RBSP byte is `first_mb_in_slice(ue)` = 0 (`1`) followed by
        // the first bits of `slice_type(ue)`, so the leading nibble encodes the
        // slice type: ue(0)=`1`→0b11, ue(1)=`010`→0b1010, ue(2)=`011`→0b1011,
        // ue(4)=`00101`→0b100101, ue(7)=`0001000`→0b10001000.
        assert!(!avc_is_i_slice(&[0x41, 0xC0]), "slice_type 0 = P");
        assert!(!avc_is_i_slice(&[0x41, 0xA0]), "slice_type 1 = B");
        assert!(avc_is_i_slice(&[0x41, 0xB0]), "slice_type 2 = I");
        assert!(!avc_is_i_slice(&[0x41, 0x90]), "slice_type 3 = SP");
        assert!(avc_is_i_slice(&[0x41, 0x94]), "slice_type 4 = SI");
        assert!(
            !avc_is_i_slice(&[0x41, 0x98]),
            "slice_type 5 = P (5 % 5 = 0)"
        );
        assert!(
            avc_is_i_slice(&[0x41, 0x88]),
            "slice_type 7 = I (7 % 5 = 2)"
        );
        // Longest valid `first_mb_in_slice` (32 leading zeros, 65 bits) with
        // emulation-prevention bytes, then `slice_type` 2, inside a slice far
        // longer than the unescaped prefix. RBSP `00 00 00 00 80 00 00 00 30`.
        let mut long = vec![0x41, 0, 0, 3, 0, 0, 0x80, 0, 0, 3, 0, 0x30];
        long.extend([0xFF; 1000]);
        assert!(avc_is_i_slice(&long), "long ue(v) + escapes, I-slice");
        // Non-VCL NAL types are never slices.
        assert!(!avc_is_i_slice(&[0x67, 0xB0]), "SPS is not a slice");
        // Too short / unparseable: false, never a panic.
        assert!(!avc_is_i_slice(&[0x41]));
        assert!(!avc_is_i_slice(&[]));
        // Length-prefixed framing takes the same decision: an SPS NAL followed
        // by an I-slice, then the same with a P-slice.
        let lp = [
            0x00, 0x00, 0x00, 0x05, 0x67, 0x42, 0x00, 0x0A, 0x1E, // SPS (5 bytes)
            0x00, 0x00, 0x00, 0x02, 0x41, 0xB0, // I-slice (2 bytes)
        ];
        assert!(access_unit_is_rap(NalCodec::Avc, &lp, true));
        let lp_p = [
            0x00, 0x00, 0x00, 0x05, 0x67, 0x42, 0x00, 0x0A, 0x1E, 0x00, 0x00, 0x00, 0x02, 0x41,
            0x9A, // P-slice
        ];
        assert!(!access_unit_is_rap(NalCodec::Avc, &lp_p, true));
    }

    #[test]
    fn access_unit_is_rap_hevc_matches_keyframe_helper() {
        // HEVC/VVC are untouched by #595: access_unit_is_rap must agree with
        // access_unit_is_keyframe exactly.
        let cra = [0x00, 0x00, 0x01, 0x2A, 0x01]; // type 21 (CRA_NUT) = 21<<1=0x2A
        assert!(access_unit_is_keyframe(NalCodec::Hevc, &cra, false));
        assert!(access_unit_is_rap(NalCodec::Hevc, &cra, false));

        let trail = [0x00, 0x00, 0x01, 0x02, 0x01]; // type 1 (TRAIL_R)
        assert!(!access_unit_is_keyframe(NalCodec::Hevc, &trail, false));
        assert!(!access_unit_is_rap(NalCodec::Hevc, &trail, false));
    }

    // ── ATSC A/53 caption SEI (issue #599) ──────────────────────────────────

    /// One complete H.264 SEI NAL, byte-for-byte extracted from the real
    /// `samples.ffmpeg.org/ffmpeg-bugs/trac/ticket2885/transformers_EIA608_H264.ts`
    /// capture (first `user_data_registered_itu_t_t35` SEI in the stream):
    /// `00 00 01` start code, NAL header `06` (SEI), `payloadType` `04`
    /// (user_data_registered_itu_t_t35), `payloadSize` `0x47` (71), the
    /// 71-byte payload — T.35 header (country `0xB5`, provider `0x0031`,
    /// `"GA94"`, type `0x03`) + a 63-byte `MPEG_cc_data()` (`cc_count` = 20) —
    /// then the real stream's trailing bytes through the NAL's actual
    /// `rbsp_trailing_bits` stop byte (`0x80`): a second, uninteresting
    /// `sei_message()` this encoder packs into the same NAL. Extending the
    /// fixture that far (rather than cutting it exactly at the T.35 payload
    /// boundary) matters: [`iter_annexb_nals`] strips trailing `zero_byte`
    /// padding from a NAL (real `rbsp_trailing_bits` always ends non-zero),
    /// and this capture's raw bytes happen to end the T.35 payload on `00 00`
    /// — cutting there would make the fixture *look* real while silently
    /// exercising a code path the real stream never hits.
    #[rustfmt::skip]
    const REAL_A53_SEI_NAL: [u8; 82] = [
        0x00, 0x00, 0x01, 0x06, 0x04, 0x47, 0xb5, 0x00, 0x31, 0x47, 0x41, 0x39,
        0x34, 0x03, 0xd4, 0xff, 0xfc, 0x80, 0x80, 0xfd, 0x80, 0x80, 0xfa, 0x00,
        0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00,
        0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00,
        0x00, 0xfa, 0x47, 0x01, 0xe1, 0x12, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa,
        0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa,
        0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xff, 0x80,
    ];

    /// The expected `MPEG_cc_data()` bytes: `REAL_A53_SEI_NAL`'s last 63 bytes
    /// (everything after the 8-byte T.35/`GA94`/type-code header).
    #[rustfmt::skip]
    const REAL_A53_CC_DATA: [u8; 63] = [
        0xd4, 0xff, 0xfc, 0x80, 0x80, 0xfd, 0x80, 0x80, 0xfa, 0x00, 0x00, 0xfa,
        0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa,
        0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa,
        0x47, 0x01, 0xe1, 0x12, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00,
        0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00, 0xfa, 0x00, 0x00,
        0xfa, 0x00, 0x00,
    ];

    /// GY/T 270-2013 clause 6.3.3 (Table 6): the China caption SEI differs only
    /// in the T.35 country code (`0x26` instead of `0xB5`); provider `0x0031`,
    /// `GA94` and `user_data_type_code` `0x03` are the same. The real-capture
    /// SEI with its country byte set to `0x26` must extract the same bytes, and
    /// any other country code must still be ignored.
    #[test]
    fn caption_cc_data_extracts_china_gyt_270_sei() {
        let mut china = REAL_A53_SEI_NAL;
        assert_eq!(china[6], 0xB5);
        china[6] = 0x26;
        assert_eq!(
            caption_cc_data(NalCodec::Avc, &china, false, &mut Findings::new()),
            REAL_A53_CC_DATA
        );
        let mut other = REAL_A53_SEI_NAL;
        other[6] = 0x27;
        assert!(caption_cc_data(NalCodec::Avc, &other, false, &mut Findings::new()).is_empty());
    }

    #[test]
    fn caption_cc_data_extracts_real_atsc_a53_sei() {
        let extracted = caption_cc_data(
            NalCodec::Avc,
            &REAL_A53_SEI_NAL,
            false,
            &mut Findings::new(),
        );
        assert_eq!(extracted, REAL_A53_CC_DATA);
    }

    #[test]
    fn caption_cc_data_finds_sei_alongside_other_nals() {
        // A non-IDR slice before the SEI, and another after — the extractor
        // must not be thrown off by surrounding VCL NALs, and must return
        // exactly the caption bytes (not, e.g., duplicated).
        let mut au = alloc::vec::Vec::new();
        au.extend_from_slice(&[0x00, 0x00, 0x01, 0x41, 0x9a]); // non-IDR slice
        au.extend_from_slice(&REAL_A53_SEI_NAL);
        au.extend_from_slice(&[0x00, 0x00, 0x01, 0x41, 0x9b]); // non-IDR slice
        let extracted = caption_cc_data(NalCodec::Avc, &au, false, &mut Findings::new());
        assert_eq!(extracted, REAL_A53_CC_DATA);
    }

    #[test]
    fn caption_cc_data_length_prefixed_matches_annexb() {
        let lp = crate::annexb::annexb_to_length_prefixed(&REAL_A53_SEI_NAL);
        let extracted = caption_cc_data(NalCodec::Avc, &lp, true, &mut Findings::new());
        assert_eq!(extracted, REAL_A53_CC_DATA);
    }

    #[test]
    fn caption_cc_data_ignores_non_caption_sei() {
        // recovery_point SEI (payloadType 6) — a real, common SEI message —
        // must not be mistaken for a caption SEI (bites the payloadType
        // discrimination, not just the T.35 signature check).
        let recovery_point = [0x00, 0x00, 0x01, 0x06, 0x06, 0x00];
        assert!(
            caption_cc_data(NalCodec::Avc, &recovery_point, false, &mut Findings::new()).is_empty()
        );

        // pic_timing SEI (payloadType 1) with an arbitrary payload.
        let pic_timing = [0x00, 0x00, 0x01, 0x06, 0x01, 0x02, 0xAA, 0xBB];
        assert!(
            caption_cc_data(NalCodec::Avc, &pic_timing, false, &mut Findings::new()).is_empty()
        );

        // user_data_registered_itu_t_t35 (payloadType 4) but the wrong
        // provider/country signature (not ATSC/GA94) — must not match.
        let wrong_signature = [
            0x00, 0x00, 0x01, 0x06, // start code + SEI header
            0x04, 0x08, // payloadType 4, payloadSize 8
            0xB5, 0x00, 0x99, b'X', b'X', b'X', b'X', 0x03, // wrong provider
        ];
        assert!(
            caption_cc_data(NalCodec::Avc, &wrong_signature, false, &mut Findings::new())
                .is_empty()
        );
    }

    #[test]
    fn caption_cc_data_rejects_declared_cc_count_overrunning_payload() {
        // A syntactically-valid T.35/GA94 header whose cc_data() declares
        // more triplets (cc_count) than fit in the SEI payload — must be
        // ignored, not read out of bounds / truncated silently as if valid.
        let truncated = [
            0x00, 0x00, 0x01, 0x06, // start code + SEI header
            0x04, 0x0A, // payloadType 4, payloadSize 10
            0xB5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, // T.35 + GA94 + type 0x03
            0x9F, 0xFF, // cc_data() header: cc_count = 31 (needs 96 more bytes, has 0)
        ];
        assert!(caption_cc_data(NalCodec::Avc, &truncated, false, &mut Findings::new()).is_empty());
    }

    #[test]
    fn caption_cc_data_hevc_prefix_and_suffix_sei() {
        // Re-wrap the real payload's T.35 body in a 2-byte HEVC SEI header
        // (prefix type 39, then suffix type 40) instead of the 1-byte AVC
        // header — proves the codec dispatch, not just the AVC path.
        let t35_and_cc_data = &REAL_A53_SEI_NAL[6..]; // payload bytes only (after payloadSize)
        for (label, nal_type) in [
            ("prefix", HEVC_PREFIX_SEI_NUT),
            ("suffix", HEVC_SUFFIX_SEI_NUT),
        ] {
            let mut au = alloc::vec::Vec::new();
            au.extend_from_slice(&[0x00, 0x00, 0x01]);
            au.push(nal_type << HEVC_NAL_TYPE_SHIFT); // HEVC NAL header byte 0
            au.push(0x01); // HEVC NAL header byte 1 (layer_id/temporal_id, arbitrary)
            au.push(0x04); // payloadType 4
            au.push(0x47); // payloadSize 71
            au.extend_from_slice(t35_and_cc_data);
            let extracted = caption_cc_data(NalCodec::Hevc, &au, false, &mut Findings::new());
            assert_eq!(extracted, REAL_A53_CC_DATA, "HEVC {label} SEI");
        }
    }

    #[test]
    fn caption_cc_data_vvc_is_always_empty() {
        // No caption SEI convention is defined for VVC here — even a byte
        // sequence that would match on AVC/HEVC must yield nothing.
        let extracted = caption_cc_data(
            NalCodec::Vvc,
            &REAL_A53_SEI_NAL,
            false,
            &mut Findings::new(),
        );
        assert!(extracted.is_empty());
    }

    #[test]
    fn caption_cc_data_no_panic_on_arbitrary_and_truncated_bytes() {
        // A grab-bag of adversarial inputs: empty, single bytes, runs of
        // 0xFF (pathological SEI varints), a truncated real SEI NAL at every
        // possible cut point, and a malformed length-prefixed declaration.
        // None of these may panic; every one is expected to yield "no
        // captions found" (possibly non-empty in a way we don't assert here —
        // the property under test is "doesn't panic", not a specific value).
        for codec in [NalCodec::Avc, NalCodec::Hevc, NalCodec::Vvc] {
            let _ = caption_cc_data(codec, &[], false, &mut Findings::new());
            let _ = caption_cc_data(codec, &[], true, &mut Findings::new());
            let _ = caption_cc_data(codec, &[0x06], false, &mut Findings::new());
            let _ = caption_cc_data(codec, &[0xFF; 32], false, &mut Findings::new());
            let _ = caption_cc_data(
                codec,
                &[0x00, 0x00, 0x01, 0x06, 0xFF, 0xFF, 0xFF],
                false,
                &mut Findings::new(),
            );
            for cut in 0..=REAL_A53_SEI_NAL.len() {
                let _ =
                    caption_cc_data(codec, &REAL_A53_SEI_NAL[..cut], false, &mut Findings::new());
            }
            // Malformed length-prefixed buffer: declares a length past the
            // end of the buffer.
            let bad_lp = [0x00, 0x00, 0x00, 0x63, 0x06, 0x04];
            let _ = caption_cc_data(codec, &bad_lp, true, &mut Findings::new());
        }
    }

    #[test]
    fn hevc_prefix_sei_nal_encodes_multi_byte_payload_types() {
        let nal = hevc_prefix_sei_nal(&[(300, &[1, 2, 3]), (255, &[]), (4, &[9])]);
        assert_eq!(nal[2], 0xFF, "payloadType 300 starts with 0xFF");
        assert_eq!(nal[3], 0x2D, "300 - 255 = 45 = 0x2D");
        assert_eq!(
            sei_messages(&nal[2..], &mut Findings::new()),
            alloc::vec![
                (300, alloc::vec![1, 2, 3]),
                (255, alloc::vec![]),
                (4, alloc::vec![9]),
            ]
        );
    }

    #[test]
    fn sei_messages_reads_a_leading_0x80_as_payload_type_not_trailing_bits() {
        // payloadType 128 (0x80) size 2, then type 5 size 1, then trailing bits.
        let body = [0x80u8, 0x02, 0xAA, 0xBB, 0x05, 0x01, 0xCC, 0x80];
        assert_eq!(
            sei_messages(&body, &mut Findings::new()),
            alloc::vec![(128, alloc::vec![0xAA, 0xBB]), (5, alloc::vec![0xCC])]
        );
    }

    #[test]
    fn append_if_atsc_cc_data_ignores_payloads_below_the_fixed_header() {
        for payload in [
            &[][..],
            &[0xB5, 0x00, 0x31][..],
            &[0xB5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34][..],
        ] {
            let mut out = Vec::new();
            append_if_atsc_cc_data(payload, &mut out);
            assert!(out.is_empty(), "no cc_data in a short payload");
        }
    }

    #[test]
    fn append_if_atsc_cc_data_ignores_a_header_without_a_cc_data_header() {
        let mut out = Vec::new();
        append_if_atsc_cc_data(&[0xB5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn append_if_atsc_cc_data_appends_a_complete_cc_data_block() {
        let payload = [
            0xB5, 0x00, 0x31, 0x47, 0x41, 0x39, 0x34, 0x03, // T.35 + GA94 + type
            0x01, 0x00, // cc_data() header: cc_count = 1
            0xAA, 0xBB, 0xCC, // one triplet
            0xDD, // marker
        ];
        let mut out = Vec::new();
        append_if_atsc_cc_data(&payload, &mut out);
        assert_eq!(out, alloc::vec![0x01, 0x00, 0xAA, 0xBB, 0xCC, 0xDD]);
    }

    #[test]
    fn sei_parse_path_unescapes_like_sample_aes_for_the_issue_inputs() {
        // Audit #2456: the SEI walk (`sei_messages` -> `EbspBytes` ->
        // `rbsp::unescape`) and Sample-AES must drop the same `03`.
        let body = [
            0x06, 0x04, 0x00, 0x00, 0x03, 0x04, // recovery_point: type 6, size 4
            0x80, // rbsp_trailing_bits
        ];
        let messages = sei_messages(&body, &mut Findings::new());
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0, 6);
        assert_eq!(
            messages[0].1,
            [0x00u8, 0x00, 0x04, 0x80],
            "the EPB after 00 00 is dropped, so the payload stays 4 bytes"
        );
        let followed = [0x00u8, 0x00, 0x03, 0x04];
        assert_eq!(crate::rbsp::unescape(&followed), &[0x00, 0x00, 0x04]);
    }

    /// The HEVC NAL unit-type constants shared with `isobmff` cannot drift:
    /// both crates name the same wire values.
    #[cfg(all(feature = "isobmff", feature = "hevc"))]
    #[test]
    fn hevc_nal_unit_type_values_match_isobmff() {
        use isobmff::nalu_types::{
            HEVC_PPS_NUT, HEVC_PREFIX_SEI_NUT, HEVC_SPS_NUT, HEVC_SUFFIX_SEI_NUT, HEVC_VPS_NUT,
        };
        for (ty, value) in [
            (HevcNalUnitType::VpsNut, HEVC_VPS_NUT),
            (HevcNalUnitType::SpsNut, HEVC_SPS_NUT),
            (HevcNalUnitType::PpsNut, HEVC_PPS_NUT),
            (HevcNalUnitType::PrefixSeiNut, HEVC_PREFIX_SEI_NUT),
            (HevcNalUnitType::SuffixSeiNut, HEVC_SUFFIX_SEI_NUT),
        ] {
            assert_eq!(ty.code(), value);
            assert_eq!(HevcNalUnitType::from_u8(value), ty);
            assert_eq!(ty.to_string(), ty.name());
        }
    }

    /// Each named AVC type round-trips through its wire value; anything else
    /// keeps its number in the reserved arm.
    #[cfg(feature = "h264")]
    #[test]
    fn avc_nal_unit_type_round_trips_its_wire_value() {
        for value in (0u8..=15).chain([20, 21]) {
            let ty = AvcNalUnitType::from_u8(value);
            assert_eq!(ty.code(), value);
            assert_eq!(ty.to_string(), ty.name());
        }
        assert_eq!(AvcNalUnitType::from_u8(31), AvcNalUnitType::Reserved(31));
    }

    #[cfg(all(feature = "h264", feature = "hevc"))]
    mod parameter_sets {
        use super::super::*;

        /// Verbatim H.264 High SPS NAL from a real stream (see `sps.rs` tests).
        const REAL_AVC_SPS: &[u8] = &[
            0x67, 0x64, 0x00, 0x0D, 0xAC, 0xD9, 0x41, 0x41, 0xFB, 0x01, 0x10, 0x00, 0x00, 0x03,
            0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x42, 0x99, 0x60,
        ];
        const REAL_HEVC_SPS: &[u8] = &test_fixtures::vectors::HEVC_MAIN_SPS_320X240;

        #[test]
        fn real_parameter_sets_are_valid() {
            assert!(parameter_set_is_valid(NalCodec::Avc, REAL_AVC_SPS));
            assert!(parameter_set_is_valid(
                NalCodec::Avc,
                &[0x68, 0xCE, 0x3C, 0x80]
            ));
            assert!(parameter_set_is_valid(NalCodec::Hevc, REAL_HEVC_SPS));
            assert!(parameter_set_is_valid(NalCodec::Hevc, &[0x40, 0x01, 0x0C]));
            assert!(parameter_set_is_valid(NalCodec::Hevc, &[0x44, 0x01, 0xC1]));
        }

        /// The #1171 shape: a plausible SPS header followed by a body longer than
        /// the `u16` record length field. Rejected even if it parsed.
        #[test]
        fn oversized_parameter_set_is_invalid() {
            for (codec, good) in [
                (NalCodec::Avc, REAL_AVC_SPS),
                (NalCodec::Hevc, REAL_HEVC_SPS),
            ] {
                let mut big = good.to_vec();
                big.resize(MAX_PARAMETER_SET_LEN + 1, 0x55);
                assert!(!parameter_set_is_valid(codec, &big));
                assert!(!parameter_set_is_valid(
                    NalCodec::Avc,
                    &[&[0x68u8][..], &[0x55; MAX_PARAMETER_SET_LEN][..]].concat()
                ));
            }
            // 85 704 bytes, the length observed in the report.
            let mut garbage = alloc::vec![0x67u8];
            garbage.resize(85_704, 0xA5);
            assert!(!parameter_set_is_valid(NalCodec::Avc, &garbage));
        }

        #[test]
        fn empty_wrong_type_and_bad_header_are_invalid() {
            for codec in [NalCodec::Avc, NalCodec::Hevc] {
                assert!(!parameter_set_is_valid(codec, &[]));
            }
            // a slice, or another codec's parameter set, is not one here
            assert!(!parameter_set_is_valid(NalCodec::Avc, &[0x65, 0x88, 0x84]));
            assert!(!parameter_set_is_valid(NalCodec::Hevc, &[0x26, 0x01, 0xAF]));
            assert!(!parameter_set_is_valid(NalCodec::Avc, REAL_HEVC_SPS));
            assert!(!parameter_set_is_valid(NalCodec::Hevc, REAL_AVC_SPS));
            // forbidden_zero_bit set
            let mut bad = REAL_AVC_SPS.to_vec();
            bad[0] |= 0x80;
            assert!(!parameter_set_is_valid(NalCodec::Avc, &bad));
            // nuh_temporal_id_plus1 == 0
            let mut bad = REAL_HEVC_SPS.to_vec();
            bad[1] &= !0x07;
            assert!(!parameter_set_is_valid(NalCodec::Hevc, &bad));
            // trailing zero byte: no RBSP stop bit
            let mut bad = REAL_AVC_SPS.to_vec();
            *bad.last_mut().unwrap() = 0;
            assert!(!parameter_set_is_valid(NalCodec::Avc, &bad));
            // VVC has no parameter-set record here
            assert!(!parameter_set_is_valid(NalCodec::Vvc, REAL_AVC_SPS));
        }

        /// Right header, but the body is not a decodable SPS.
        #[test]
        fn unparseable_sps_is_invalid() {
            assert!(!parameter_set_is_valid(
                NalCodec::Avc,
                &[0x67, 0x42, 0x00, 0x1E, 0xAB, 0x40]
            ));
            let truncated = &REAL_HEVC_SPS[..8];
            assert!(!parameter_set_is_valid(NalCodec::Hevc, truncated));
        }

        #[test]
        fn parameter_set_length_boundaries_are_inclusive_and_reject_a_bare_header() {
            // Exactly the maximum record length, non-zero stop bit: accepted.
            let max_pps = [&[0x68u8][..], &[0x55; MAX_PARAMETER_SET_LEN - 1][..]].concat();
            assert_eq!(max_pps.len(), MAX_PARAMETER_SET_LEN);
            assert!(parameter_set_is_valid(NalCodec::Avc, &max_pps));
            // A 1-byte "PPS" has no body: rejected.
            assert!(!parameter_set_is_valid(NalCodec::Avc, &[0x68]));
            // The smallest real PPS (2 bytes) is accepted; a zero trailing byte is not.
            assert!(parameter_set_is_valid(NalCodec::Avc, &[0x68, 0x01]));
            assert!(!parameter_set_is_valid(NalCodec::Avc, &[0x68, 0x00]));
        }

        /// A Baseline-profile H.264 SPS whose 16x16 picture is cropped by
        /// `(left, right, top, bottom)` chroma-sample offsets.
        fn avc_sps_with_crop(crop: (u64, u64, u64, u64)) -> Vec<u8> {
            let (left, right, top, bottom) = crop;
            let mut nal = alloc::vec![0x67u8, 66, 0x00, 30];
            let mut s = test_fixtures::bits::BitWriter::new();
            s.ue(0); // seq_parameter_set_id
            s.ue(0); // log2_max_frame_num_minus4
            s.ue(2); // pic_order_cnt_type
            s.ue(1); // max_num_ref_frames
            s.bit(false); // gaps_in_frame_num_value_allowed_flag
            s.ue(0); // pic_width_in_mbs_minus1 -> 16
            s.ue(0); // pic_height_in_map_units_minus1 -> 16
            s.bit(true); // frame_mbs_only_flag
            s.bit(true); // direct_8x8_inference_flag
            s.bit(true); // frame_cropping_flag
            s.ue(left);
            s.ue(right);
            s.ue(top);
            s.ue(bottom);
            s.bit(false); // vui_parameters_present_flag
            s.bit(true); // rbsp_stop_one_bit
            nal.extend_from_slice(&crate::rbsp::escape(&s.finish()));
            nal
        }

        /// A 4:2:0 HEVC SPS whose 16x16 picture is cropped by
        /// `(left, right, top, bottom)` chroma-sample offsets.
        fn hevc_sps_with_conformance_window(window: (u64, u64, u64, u64)) -> Vec<u8> {
            let (left, right, top, bottom) = window;
            let mut nal = alloc::vec![0x42u8, 0x01];
            let mut s = test_fixtures::bits::BitWriter::new();
            s.u(4, 0); // sps_video_parameter_set_id
            s.u(3, 0); // sps_max_sub_layers_minus1
            s.bit(true); // sps_temporal_id_nesting_flag
            s.u(2, 0); // general_profile_space
            s.bit(false); // general_tier_flag
            s.u(5, 1); // general_profile_idc
            s.u(32, 0); // general_profile_compatibility_flags
            s.u(48, 0); // general_constraint_indicator_flags
            s.u(8, 93); // general_level_idc
            s.ue(0); // sps_seq_parameter_set_id
            s.ue(1); // chroma_format_idc
            s.ue(16); // pic_width_in_luma_samples
            s.ue(16); // pic_height_in_luma_samples
            s.bit(true); // conformance_window_flag
            s.ue(left);
            s.ue(right);
            s.ue(top);
            s.ue(bottom);
            s.ue(0); // bit_depth_luma_minus8
            s.ue(0); // bit_depth_chroma_minus8
            s.ue(3); // log2_max_pic_order_cnt_lsb_minus4
            s.bit(false); // sps_sub_layer_ordering_info_present_flag
            s.ue(0); // sps_max_dec_pic_buffering_minus1
            s.ue(0); // sps_max_num_reorder_pics
            s.ue(0); // sps_max_latency_increase_plus1
            s.ue(0); // log2_min_luma_coding_block_size_minus3
            s.ue(3); // log2_diff_max_min_luma_coding_block_size
            s.ue(0); // log2_min_luma_transform_block_size_minus2
            s.ue(3); // log2_diff_max_min_luma_transform_block_size
            s.ue(1); // max_transform_hierarchy_depth_inter
            s.ue(1); // max_transform_hierarchy_depth_intra
            s.bit(false); // scaling_list_enabled_flag
            s.bit(false); // amp_enabled_flag
            s.bit(false); // sample_adaptive_offset_enabled_flag
            s.bit(false); // pcm_enabled_flag
            s.ue(0); // num_short_term_ref_pic_sets
            s.bit(false); // long_term_ref_pics_present_flag
            s.bit(false); // sps_temporal_mvp_enabled_flag
            s.bit(false); // strong_intra_smoothing_enabled_flag
            s.bit(false); // vui_parameters_present_flag
            s.bit(true); // rbsp_stop_one_bit
            nal.extend_from_slice(&crate::rbsp::escape(&s.finish()));
            nal
        }

        #[test]
        fn parameter_set_that_decodes_to_zero_geometry_is_invalid() {
            for (crop, geometry) in [((8, 0, 0, 0), (0, 16)), ((0, 0, 8, 0), (16, 0))] {
                let avc = avc_sps_with_crop(crop);
                let info = crate::sps::decode_avc_sps(&avc).expect("AVC SPS decodes");
                assert_eq!((info.width(), info.height()), geometry);
                assert!(!parameter_set_is_valid(NalCodec::Avc, &avc));

                let hevc = hevc_sps_with_conformance_window(crop);
                let info = crate::sps::decode_hevc_sps(&hevc).expect("HEVC SPS decodes");
                assert_eq!((info.width(), info.height()), geometry);
                assert!(!parameter_set_is_valid(NalCodec::Hevc, &hevc));
            }
        }
    }
}

#[cfg(test)]
mod parameter_set_id_tests {
    use super::*;
    use alloc::vec;
    use test_fixtures::bits::BitWriter;

    fn avc_sps(id: u64) -> Vec<u8> {
        let mut s = BitWriter::new();
        s.u(8, 66).u(8, 0).u(8, 30).ue(id).bit(true);
        let mut nal = vec![0x67u8];
        nal.extend_from_slice(&s.trailing());
        nal
    }

    fn avc_pps(id: u64) -> Vec<u8> {
        let mut s = BitWriter::new();
        s.ue(id).ue(0).bit(true);
        let mut nal = vec![0x68u8];
        nal.extend_from_slice(&s.trailing());
        nal
    }

    fn length_prefixed(nals: &[Vec<u8>]) -> Vec<u8> {
        let mut au = Vec::new();
        for nal in nals {
            au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            au.extend_from_slice(nal);
        }
        au
    }

    #[test]
    fn avc_au_keeps_one_set_per_id_however_many_it_carries() {
        let mut nals = Vec::new();
        for round in 0..50u8 {
            for id in 0..=AVC_SPS_ID_MAX {
                let mut sps = avc_sps(id);
                sps.push(round);
                nals.push(sps);
            }
            for id in 0..=255u64 {
                let mut pps = avc_pps(id);
                pps.push(round);
                nals.push(pps);
            }
        }
        let (sps, pps) = avc_access_unit_parameter_sets(&length_prefixed(&nals));
        assert_eq!(sps.len(), 32);
        assert_eq!(pps.len(), 256);
        assert!(
            sps.iter().all(|s| s.as_bytes().last() == Some(&49)),
            "the latest set of each id wins"
        );
    }

    #[test]
    fn avc_au_ignores_sets_whose_id_does_not_decode_or_is_out_of_range() {
        let stunted = vec![0x67u8];
        let beyond = avc_sps(AVC_SPS_ID_MAX + 1);
        let (sps, pps) = avc_access_unit_parameter_sets(&length_prefixed(&[
            stunted,
            beyond,
            vec![0x68u8],
            avc_sps(3),
            avc_pps(7),
        ]));
        assert_eq!(sps.len(), 1);
        assert_eq!(avc_sps_id(sps[0].as_bytes()), Some(3));
        assert_eq!(pps.len(), 1);
    }

    #[test]
    fn avc_au_keeps_sets_of_distinct_ids_in_stream_order() {
        let (sps, _) =
            avc_access_unit_parameter_sets(&length_prefixed(&[avc_sps(5), avc_sps(2), avc_sps(5)]));
        let ids: Vec<_> = sps.iter().map(|s| avc_sps_id(s.as_bytes())).collect();
        assert_eq!(ids, [Some(5), Some(2)]);
    }

    #[cfg(feature = "hevc")]
    #[test]
    fn hevc_ids_cover_the_whole_legal_range() {
        let mut vps = vec![0x40u8, 0x01];
        vps.push(0xF0 | 0x0C);
        assert_eq!(hevc_vps_id(&vps), Some(15));
        assert_eq!(hevc_vps_id(&[0x40, 0x01]), None);
        assert_eq!(hevc_vps_id(&[0x40, 0x09, 0x10]), None, "not base layer");
        for id in [0u64, 1, 15, 16, 63] {
            let mut s = BitWriter::new();
            s.ue(id).ue(0).bit(true);
            let mut pps = vec![0x44u8, 0x01];
            pps.extend_from_slice(&s.trailing());
            assert_eq!(hevc_pps_ids(&pps), Some((id as u8, 0)), "pps id {id}");
        }
        let mut s = BitWriter::new();
        s.ue(64).ue(0).bit(true);
        let mut pps = vec![0x44u8, 0x01];
        pps.extend_from_slice(&s.trailing());
        assert_eq!(hevc_pps_ids(&pps), None, "above 63");
        assert_eq!(hevc_pps_id(&pps), None, "above 63");
        let mut s = BitWriter::new();
        s.ue(63).ue(40).bit(true);
        let mut pps = vec![0x44u8, 0x01];
        pps.extend_from_slice(&s.trailing());
        assert_eq!(
            hevc_pps_id(&pps),
            Some(63),
            "the id does not depend on the SPS id"
        );
    }
}
