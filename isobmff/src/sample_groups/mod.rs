//! ProducerReferenceTimeBox, SampleGroupDescriptionBox, SampleToGroupBox, and
//! SubSampleInformationBox — ISO/IEC 14496-12:2026 §8.14.5, §8.9.2, §8.9.3,
//! §8.7.7.
//!
//! Typed containers for:
//!
//! | Box   | Name                           | Section   | Description                                       |
//! |-------|--------------------------------|-----------|---------------------------------------------------|
//! | `prft`| ProducerReferenceTimeBox       | §8.14.5   | NTP wall-clock anchor for the reference track     |
//! | `sgpd`| SampleGroupDescriptionBox      | §8.9.3    | Per-grouping-type sample group description table  |
//! | `sbgp`| SampleToGroupBox               | §8.9.2    | Maps samples to sample group description indices  |
//! | `subs`| SubSampleInformationBox        | §8.7.7    | Per-sample sub-sample size/priority table         |
//!
//! All boxes are FullBoxes. Sizes are computed from fields; no `self.raw`
//! passthrough in any serializer.
//!
//! # Spec citations
//!
//! - **prft**: ISO/IEC 14496-12:2026 §8.14.5.2 — version 0: `media_time` is u32;
//!   version 1: `media_time` is u64.
//! - **sgpd**: ISO/IEC 14496-12:2026 §8.9.3.2 — version >= 1: `default_length`
//!   present; version >= 2: `default_group_description_index` also present;
//!   version 3 is an essential group ([`SampleGroupDescriptionBox::is_essential`]);
//!   version 0 is deprecated. `'roll'` (RollRecoveryEntry) and the
//!   ISO/IEC 23008-12:2025 image-sequence and region entries (`'eqiv'`, the
//!   five bracketing types, `'pano'`, `'refs'`, `'regm'`, `'udes'`) are typed;
//!   every other grouping type is stored as raw bytes via
//!   [`SgpdEntry::Unknown`].
//! - **sbgp**: ISO/IEC 14496-12:2026 §8.9.2.2 — version 0: no
//!   `grouping_type_parameter`; version 1: `grouping_type_parameter` present.
//! - **subs**: ISO/IEC 14496-12:2026 §8.7.7.2 — version 0: `subsample_size` is
//!   u16; version 1: `subsample_size` is u32; version 2 (the reference form,
//!   [`SubSampleInformationBoxV2`]) pairs with the `ssrt` box (§8.7.10,
//!   [`SubSampleReferenceTableBox`]).

use crate::box_support::bounded_entry_count;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, FULLBOX_EXTRA_SIZE, FULLBOX_FLAGS_MASK,
    typed_body_checked as parse_typed_body,
};
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::ids::TrackId;
use broadcast_core::len::{fit_mask, need_in, need_out};
use broadcast_core::wire::{Reader, Writer};

use broadcast_core::{Parse, Serialize};

// ---------------------------------------------------------------------------
// Wire-layout constants
// ---------------------------------------------------------------------------

const U16_LEN: usize = core::mem::size_of::<u16>();
const U64_LEN: usize = core::mem::size_of::<u64>();
const SGPD_ENTRY_PREFIX_LEN: usize = core::mem::size_of::<u32>();
const SUBS_ENTRY_HEADER_LEN: usize = core::mem::size_of::<u32>() + core::mem::size_of::<u16>();
const SUBS_V2_ENTRY_HEADER_LEN: usize = core::mem::size_of::<u32>() + core::mem::size_of::<u16>();

/// Four-CC of the Producer Reference Time Box (`prft`, ISO/IEC 14496-12:2026 §8.14.5).
pub const PRFT: [u8; 4] = *b"prft";
const PRFT_TYPE: u32 = u32::from_be_bytes(PRFT);
const SGPD_TYPE: u32 = u32::from_be_bytes(*b"sgpd");
const SBGP_TYPE: u32 = u32::from_be_bytes(*b"sbgp");
const SUBS_TYPE: u32 = u32::from_be_bytes(*b"subs");
const SSRT_TYPE: u32 = u32::from_be_bytes(*b"ssrt");

/// First `sgpd` version with `default_length` and per-entry `description_length` — ISO/IEC 14496-12:2026 §8.9.3.2.
pub const SGPD_VERSION_DEFAULT_LENGTH: u8 = 1;
/// First `sgpd` version with `default_group_description_index` — §8.9.3.2.
pub const SGPD_VERSION_GROUP_INDEX: u8 = 2;
/// `sgpd` version marking an essential sample group description — §8.9.3.1.
pub const SGPD_VERSION_ESSENTIAL: u8 = 3;

/// First `subs` version that uses the reference form — ISO/IEC 14496-12:2026 §8.7.7.2.
pub const SUBS_VERSION_REFERENCE: u8 = 2;

const HAS_REFERENCE_BIT: u8 = 0x80;
const SUBS_SIZE16_BIT: u8 = 0x80;
const SUBS_SHORT_REF_BIT: u8 = 0x40;
const PROP_DISCARDABLE_BIT: u8 = 0x40;
const PROP_HAS_PRIORITY_BIT: u8 = 0x20;
const PROP_HAS_CSP_BIT: u8 = 0x10;
const PROP_CSP_LEN_SHIFT: u32 = 2;
const PROP_CSP_LEN_MASK: u8 = 0x03;
/// The six reserved bits of a version-2 `subs` byte after `entry_count` —
/// ISO/IEC 14496-12:2026 §8.7.7.3.
const SUBS_CFG_RESERVED_MASK: u8 = 0x3F;
/// The two reserved bits closing a version-2 `subs` property byte — §8.7.7.3.
const PROP_RESERVED_MASK: u8 = 0x03;
const SSRT_PROP_DISCARDABLE_BIT: u8 = 0x80;
const SSRT_PROP_HAS_PRIORITY_BIT: u8 = 0x40;
const SSRT_PROP_HAS_CSP_BIT: u8 = 0x20;
const SSRT_PROP_CSP_LEN_SHIFT: u32 = 3;
/// The three reserved bits closing an `ssrt` entry byte — §8.7.10.
const SSRT_PROP_RESERVED_MASK: u8 = 0x07;
const SHORT_REF_BITS: u32 = 7;
const LONG_REF_BITS: u32 = 15;
const MAX_CSP_LEN: usize = 4;

/// Grouping type `'roll'` (RollRecoveryEntry) — ISO/IEC 14496-12:2026 §10.1.
pub const GROUPING_TYPE_ROLL: u32 = u32::from_be_bytes(*b"roll");

/// Grouping type `'prol'` (AudioPreRollEntry) — ISO/IEC 14496-12:2026 §10.1.
pub const GROUPING_TYPE_PROL: u32 = u32::from_be_bytes(*b"prol");

/// Grouping type `'seig'` (CencSampleEncryptionInformationGroupEntry) —
/// ISO/IEC 23001-7 (CENC). Maps a run of samples to a KID/IV-size/pattern
/// override distinct from the track's `tenc` default, i.e. per-sample-group
/// key rotation within a single track. Not parsed as a typed [`SgpdEntry`]
/// variant by this module (it carries CENC-specific fields `tenc.rs` would
/// need to interpret, not just a bare distance/count); exposed here purely
/// as the FourCC constant a decrypt/encrypt path can test `grouping_type`
/// against to detect the presence of key-rotation content it does not yet
/// implement, rather than silently decrypting every sample with only the
/// track default key (see `transmux::cenc_decrypt`, issue #990).
pub const GROUPING_TYPE_SEIG: u32 = u32::from_be_bytes(*b"seig");

/// Grouping type `'eqiv'` (VisualEquivalenceEntry) —
/// ISO/IEC 23008-12:2025 6.8.1.2.
pub const GROUPING_TYPE_EQIV: u32 = u32::from_be_bytes(*b"eqiv");
/// Grouping type `'aebr'` (AutoExposureBracketingEntry) —
/// ISO/IEC 23008-12:2025 6.8.6.2.2.
pub const GROUPING_TYPE_AEBR: u32 = u32::from_be_bytes(*b"aebr");
/// Grouping type `'wbbr'` (WhiteBalanceBracketingEntry) — 6.8.6.3.2.
pub const GROUPING_TYPE_WBBR: u32 = u32::from_be_bytes(*b"wbbr");
/// Grouping type `'fobr'` (FocusBracketingEntry) — 6.8.6.4.2.
pub const GROUPING_TYPE_FOBR: u32 = u32::from_be_bytes(*b"fobr");
/// Grouping type `'afbr'` (FlashExposureBracketingEntry) — 6.8.6.5.2.
pub const GROUPING_TYPE_AFBR: u32 = u32::from_be_bytes(*b"afbr");
/// Grouping type `'dobr'` (DepthOfFieldBracketingEntry) — 6.8.6.6.2.
pub const GROUPING_TYPE_DOBR: u32 = u32::from_be_bytes(*b"dobr");
/// Grouping type `'pano'` (PanoramaEntry) — 6.8.8.2.
pub const GROUPING_TYPE_PANO: u32 = u32::from_be_bytes(*b"pano");
/// Grouping type `'refs'` (DirectReferenceSamplesList) — 7.4.1.
pub const GROUPING_TYPE_REFS: u32 = u32::from_be_bytes(*b"refs");
/// Grouping type `'regm'` (region-to-annotation mapping) — 11.4.3.1.
pub const GROUPING_TYPE_REGM: u32 = u32::from_be_bytes(*b"regm");
/// Grouping type `'udes'` (UserDescriptionSampleGroupEntry) — 11.4.3.2.
pub const GROUPING_TYPE_UDES: u32 = u32::from_be_bytes(*b"udes");
/// Grouping type `'oinf'` (ISO/IEC 14496-15:2017 9.6.2).
pub const GROUPING_TYPE_OINF: u32 = u32::from_be_bytes(*b"oinf");
/// Grouping type `'trif'` (ISO/IEC 14496-15:2017 10.3).
pub const GROUPING_TYPE_TRIF: u32 = u32::from_be_bytes(*b"trif");
/// Grouping type `'rap '` (VisualRandomAccessEntry) — ISO/IEC 14496-12:2026 §10.4.
pub const GROUPING_TYPE_RAP: u32 = u32::from_be_bytes(*b"rap ");
/// Grouping type `'tele'` (TemporalLevelEntry) — ISO/IEC 14496-12:2026 §10.5.
pub const GROUPING_TYPE_TELE: u32 = u32::from_be_bytes(*b"tele");
/// Grouping type `'sap '` (SAPEntry) — ISO/IEC 14496-12:2026 §10.6.
pub const GROUPING_TYPE_SAP: u32 = u32::from_be_bytes(*b"sap ");
/// Grouping type `'edrp'` (VisualEdrapEntry) — ISO/IEC 14496-12:2026 §10.11.
pub const GROUPING_TYPE_EDRP: u32 = u32::from_be_bytes(*b"edrp");
/// Grouping type `'alst'` (AlternativeStartupEntry) — ISO/IEC 14496-12:2026 §10.3.
pub const GROUPING_TYPE_ALST: u32 = u32::from_be_bytes(*b"alst");
/// Grouping type `'it35'` (T35SampleGroupEntry) — ISO/IEC 14496-12:2026 §10.13.
pub const GROUPING_TYPE_IT35: u32 = u32::from_be_bytes(*b"it35");
/// Grouping type `'esgh'` (EssentialDescriptionsHierarchyEntry) — ISO/IEC 14496-12:2026 §10.12.
pub const GROUPING_TYPE_ESGH: u32 = u32::from_be_bytes(*b"esgh");
/// Grouping type `'rash'` (RateShareEntry) — ISO/IEC 14496-12:2026 §10.2.
pub const GROUPING_TYPE_RASH: u32 = u32::from_be_bytes(*b"rash");
/// Grouping type `'casg'` (CleanApertureEntry) — ISO/IEC 14496-12:2026 §10.10.
pub const GROUPING_TYPE_CASG: u32 = u32::from_be_bytes(*b"casg");
/// Grouping type `'drap'` (VisualDRAPEntry) — ISO/IEC 14496-12:2026 §10.8.
pub const GROUPING_TYPE_DRAP: u32 = u32::from_be_bytes(*b"drap");
/// Grouping type `'pasr'` (PixelAspectRatioEntry) — ISO/IEC 14496-12:2026 §10.9.
pub const GROUPING_TYPE_PASR: u32 = u32::from_be_bytes(*b"pasr");
/// Grouping type `'stmi'` (SampleToMetadataItemEntry) — ISO/IEC 14496-12:2026 §10.7.
pub const GROUPING_TYPE_STMI: u32 = u32::from_be_bytes(*b"stmi");
/// Grouping type `'avss'` (AVCSubSequenceEntry) — ISO/IEC 14496-15:2017 5.4.7.2.
pub const GROUPING_TYPE_AVSS: u32 = u32::from_be_bytes(*b"avss");
/// Grouping type `'avll'` (AVCLayerEntry) — ISO/IEC 14496-15:2017 5.4.7.3.
pub const GROUPING_TYPE_AVLL: u32 = u32::from_be_bytes(*b"avll");
/// Grouping type `'sync'` (SyncSampleEntry) — ISO/IEC 14496-15:2017 8.4.4.
pub const GROUPING_TYPE_SYNC: u32 = u32::from_be_bytes(*b"sync");
/// Grouping type `'tscl'` (TemporalLayerEntry) — ISO/IEC 14496-15:2017 8.4.5.
pub const GROUPING_TYPE_TSCL: u32 = u32::from_be_bytes(*b"tscl");
/// Grouping type `'tsas'` (TemporalSubLayerEntry) — ISO/IEC 14496-15:2017 8.4.6.
pub const GROUPING_TYPE_TSAS: u32 = u32::from_be_bytes(*b"tsas");
/// Grouping type `'stsa'` (StepwiseTemporalLayerEntry) — ISO/IEC 14496-15:2017 8.4.7.
pub const GROUPING_TYPE_STSA: u32 = u32::from_be_bytes(*b"stsa");
/// Grouping type `'lbli'` (LhvcExternalBaseLayerInfo) — ISO/IEC 14496-15:2017 9.6.1.
pub const GROUPING_TYPE_LBLI: u32 = u32::from_be_bytes(*b"lbli");
/// Grouping type `'linf'` (LayerInfoGroupEntry) — ISO/IEC 14496-15:2017 9.6.3.
pub const GROUPING_TYPE_LINF: u32 = u32::from_be_bytes(*b"linf");
/// Grouping type `'nalm'` (NaluMapEntry) — ISO/IEC 14496-15:2017 10.2.
pub const GROUPING_TYPE_NALM: u32 = u32::from_be_bytes(*b"nalm");
/// Grouping type `'scif'` (ScalableGroupEntry) — ISO/IEC 14496-15:2017 Annex B.2.11.2.
pub const GROUPING_TYPE_SCIF: u32 = u32::from_be_bytes(*b"scif");
/// Grouping type `'mvif'` (MultiviewGroupEntry) — ISO/IEC 14496-15:2017 Annex B.2.11.3.
pub const GROUPING_TYPE_MVIF: u32 = u32::from_be_bytes(*b"mvif");
/// Grouping type `'scnm'` (ScalableNaluMapEntry) — ISO/IEC 14496-15:2017 Annex B.3.2.
pub const GROUPING_TYPE_SCNM: u32 = u32::from_be_bytes(*b"scnm");
/// Grouping type `'dtrt'` (DecodeRetimingEntry) — ISO/IEC 14496-15:2017 Annex B.4.2.
pub const GROUPING_TYPE_DTRT: u32 = u32::from_be_bytes(*b"dtrt");
/// Grouping type `'vipr'` (ViewPriorityEntry) — ISO/IEC 14496-15:2017 Annex B.5.2.
pub const GROUPING_TYPE_VIPR: u32 = u32::from_be_bytes(*b"vipr");
/// Grouping type `'av1f'` (AV1ForwardKeyFrameSampleGroupEntry) — AV1 ISOBMFF binding 2.5.
pub const GROUPING_TYPE_AV1F: u32 = u32::from_be_bytes(*b"av1f");
/// Grouping type `'av1m'` (AV1MultiFrameSampleGroupEntry) — AV1 ISOBMFF binding 2.6.
pub const GROUPING_TYPE_AV1M: u32 = u32::from_be_bytes(*b"av1m");
/// Grouping type `'av1s'` (AV1SwitchFrameSampleGroupEntry) — AV1 ISOBMFF binding 2.7.
pub const GROUPING_TYPE_AV1S: u32 = u32::from_be_bytes(*b"av1s");
/// Grouping type `'av1M'` (AV1MetadataSampleGroupEntry) — AV1 ISOBMFF binding 2.8.
pub const GROUPING_TYPE_AV1_META: u32 = u32::from_be_bytes(*b"av1M");
/// Grouping type `'3gag'` (3GPP PSS Annex G sample group) — ETSI TS 126 244 9.2.1.
pub const GROUPING_TYPE_3GAG: u32 = u32::from_be_bytes(*b"3gag");
/// Grouping type `'avcb'` (video HRD sample group) — ETSI TS 126 244 9.2.2.
pub const GROUPING_TYPE_AVCB: u32 = u32::from_be_bytes(*b"avcb");

/// Bytes of an `'eqiv'` entry: `time_offset` + `timescale_multiplier`.
const EQIV_ENTRY_LEN: usize = 4;
/// Bytes of an `'aebr'` entry: `exposure_step` + `exposure_numerator`.
const AEBR_ENTRY_LEN: usize = 2;
/// Bytes of a `'wbbr'` entry: `blue_amber` + `green_magenta`.
const WBBR_ENTRY_LEN: usize = 3;
/// Bytes of a `'fobr'` entry: `focus_distance_numerator` + denominator.
const FOBR_ENTRY_LEN: usize = 4;
/// Bytes of an `'afbr'` entry: `flash_exposure_numerator` + denominator.
const AFBR_ENTRY_LEN: usize = 2;
/// Bytes of a `'dobr'` entry: `f_stop_numerator` + denominator.
const DOBR_ENTRY_LEN: usize = 2;
/// Bytes of a `'pano'` entry: `frame_number`.
const PANO_ENTRY_LEN: usize = 2;
/// Offset of a second 16-bit field in an entry.
const SECOND_U16_OFFSET: usize = core::mem::size_of::<u16>();

// ---------------------------------------------------------------------------

mod group_entries;
mod group_entries_more;
mod group_entries_nalu;
mod mapping;
mod prft;
mod sbgp;
mod sgpd;
mod subs;
mod subs_v2;
pub use group_entries::*;
pub use group_entries_more::*;
pub use group_entries_nalu::*;
pub use mapping::*;
pub use prft::*;
pub use sbgp::*;
pub use sgpd::*;
pub use subs::*;
pub use subs_v2::*;
#[cfg(test)]
mod tests;
