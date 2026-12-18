//! DVB bitmap subtitling (ETSI EN 300 743 V1.6.1): the PES data field of a
//! subtitle stream (`data_identifier` 0x20) as typed segments (page, region,
//! CLUT, object data, display definition, disparity signalling, alternative
//! CLUT, end of display set and stuffing), each serialising back to the same
//! bytes. It sits below subtitle extractors and head-end tooling, is fed the
//! reassembled PES payload from `mpeg-ts` and `mpeg-pes`, and depends only on
//! `broadcast-core`.
//!
//! The `decoder` module groups a service's segments into display sets and
//! composes a page into RGBA region bitmaps (EN 300 743 §5); it is not a
//! player: no clock is read and disparity is not applied. It is
//! `no_std` + `alloc`, and a segment it cannot type is kept verbatim as
//! [`AnySegment::Unknown`] or [`AnySegment::Malformed`] so a capture still
//! round-trips.
//!
//! # Quickstart
//!
//! ```rust
//! use broadcast_core::Parse;
//! use dvb_subtitle::{AnySegment, DATA_IDENTIFIER, END_OF_PES_MARKER, PesDataField, SYNC_BYTE};
//!
//! let bytes = [
//!     DATA_IDENTIFIER,
//!     0x00,
//!     SYNC_BYTE,
//!     0x80, 0x00, 0x01, 0x00, 0x00,
//!     END_OF_PES_MARKER,
//! ];
//! let field = PesDataField::parse(&bytes)?;
//! assert_eq!(field.segments.len(), 1);
//! assert!(matches!(field.segments[0], AnySegment::EndOfDisplaySet(_)));
//! # Ok::<(), dvb_subtitle::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse a PES data field into segments: [`PesDataField`],
//!   `examples/parse_segment.rs`.
//! - Walk every segment kind of a multi-segment field: [`AnySegment`],
//!   `examples/parse_full_pes.rs`.
//! - Serialise a field back to identical bytes: [`PesDataField`],
//!   `examples/roundtrip.rs`.
//! - Read a display's size: [`DisplayDefinitionSegment`],
//!   `examples/parse_segment.rs`.
//! - Read page regions and character strings: [`PageCompositionSegment`],
//!   [`ObjectDataSegment`], `examples/parse_full_pes.rs`.
//! - Decode 2/4/8-bit pixel runs: [`PixelDataSubBlock::runs`], `examples/object_runs.rs`.
//! - Report EN 300 743 shall rules a damaged input breaks:
//!   [`PesDataField::conformance`], no example yet.
//! - Read CLUT colours as RGBA: [`ClutDefinitionSegment`], no example yet.
//! - Group one service's segments into display sets: [`decoder::DisplaySetCollector`].
//! - Decode a page to RGBA regions: [`decoder::state::Decoder`], `examples/decode_display_set.rs`.
//! - Encode pixel-data code strings and a field: [`encode_code_string`],
//!   [`encode_field`].
//!
//! # Modules
//!
//! The segments are re-exported at the root; the decoder lives in the public
//! module `decoder`.
//!
//! Container: [`PesDataField`], [`AnySegment`], [`SegmentDef`] and the wire
//! constants [`DATA_IDENTIFIER`], [`SUBTITLE_STREAM_ID`], [`SYNC_BYTE`],
//! [`END_OF_PES_MARKER`].
//!
//! Composition: [`PageCompositionSegment`], [`RegionCompositionSegment`],
//! [`DisplayDefinitionSegment`], [`EndOfDisplaySetSegment`],
//! [`StuffingSegment`].
//!
//! Colour: [`ClutDefinitionSegment`], [`AlternativeClutSegment`],
//! [`ResolvedClut`] (a CLUT family from its §10 defaults).
//!
//! Objects: [`ObjectDataSegment`] with [`ObjectDataPayload`],
//! [`PixelDataSubBlock`] and [`PixelRun`]; map tables [`MapTable2To4`],
//! [`MapTable2To8`], [`MapTable4To8`] (Table 20's data_type 0x20-0x22
//! sub-blocks) and the §9 depth reductions [`reduce_4_to_2`],
//! [`reduce_8_to_2`], [`reduce_8_to_4`].
//!
//! 3D: [`DisparitySignallingSegment`].
//!
//! Errors: [`Error`] and [`Result`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std` and the `std::error::Error` impls.
//! - `serde`: serialize-only `serde::Serialize` on segments.
//!
//! # Damaged input
//!
//! The policy is refuse-or-report:
//!
//! - **Refuse** (return `Err`) only when framing is lost: a bad `sync_byte`;
//!   a sub-block whose length cannot be determined; a reserved
//!   `output_bit_depth`, because the entry width is then unknown; or a
//!   `data_identifier` other than `0x20`, which means another payload format
//!   (EN 300 743 §6.2), not a damaged subtitle field.
//! - **Keep and report** everything else: a partial trailing entry or extra
//!   bytes stay verbatim in the segment's `trailing` field (or `suffix`), so
//!   `serialize(parse(x)) == x`. A segment whose `segment_length` runs past
//!   the end of the field is parsed best-effort too: the whole segments
//!   before it are typed and everything from its sync byte on is kept
//!   verbatim, with [`PesDataField::truncated_segment`] set and
//!   [`PesDataField::end_of_pes_data_field_marker`] `None`. Reserved enum
//!   values are kept as `Reserved(v)`; and every "shall" rule the input
//!   breaks is reported by [`PesDataField::conformance`] (and each
//!   segment's own `conformance`) as `broadcast_core::damage::Damage` with
//!   kind `DamageKind::MetadataUninterpreted`. Severity is
//!   `Severity::Degraded` when the violation changes what is drawn (a
//!   region or object outside its display or region, a reserved
//!   `object_coding_method`, a non-zero `reserved_runs`, a trailing partial
//!   entry, a segment truncated by the field's end) and
//!   `Severity::Informational` otherwise.
//!
//! # Spec citations
//!
//! ETSI EN 300 743 V1.6.1: §6.2 Table 3 (PES data field), §7.2.1 (display
//! definition), §7.2.2 (page composition), §7.2.3 (region composition),
//! §7.2.4 (CLUT definition), §7.2.5 (object data), §7.2.6 (end of display set),
//! §7.2.7 (disparity signalling), §7.2.8 (alternative CLUT), §7.2.0 Table 7
//! (stuffing).
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

mod any;
pub mod decoder;
mod error;
mod pes_data_field;
mod segments;
mod traits;

pub use any::AnySegment;
pub use error::{Error, Result};
pub use pes_data_field::PesDataField;
pub use traits::SegmentDef;

/// The `data_identifier` for DVB subtitle streams (0x20).
pub use pes_data_field::DATA_IDENTIFIER;
/// The `end_of_PES_data_field_marker` (0xFF).
pub use pes_data_field::END_OF_PES_MARKER;
/// The `subtitle_stream_id` identifying a DVB subtitle stream (0x00).
pub use pes_data_field::SUBTITLE_STREAM_ID;
/// The sync_byte prefixing each subtitling segmentation (0x0F).
pub use pes_data_field::SYNC_BYTE;

// Re-export segment types and enums for convenience.
pub use segments::alternative_clut::{
    AlternativeClutEntry, AlternativeClutSegment, ClutParameters, ColourComponentType,
    DynamicRangeAndColourGamut, OutputBitDepth,
};
pub use segments::clut_definition::{ClutDefinitionSegment, ClutEntry, RGBA_CHANNELS, Rgba};
pub use segments::default_clut::{
    CLUT_4_ENTRIES, CLUT_16_ENTRIES, CLUT_256_ENTRIES, ResolvedClut, default_clut_4_rgba,
    default_clut_16_rgba, default_clut_256_rgba, default_clut_rgba,
};
pub use segments::disparity_signalling::{
    DisparityRegion, DisparityShiftInterval, DisparityShiftUpdateSequence,
    DisparitySignallingSegment, Subregion, SubregionPosition,
};
pub use segments::display_definition::{DisplayDefinitionSegment, DisplayWindow};
pub use segments::end_of_display_set::EndOfDisplaySetSegment;
pub use segments::map_table::{
    MAP_TABLE_2_TO_4_BYTES, MAP_TABLE_2_TO_4_ENTRIES, MAP_TABLE_2_TO_8_BYTES,
    MAP_TABLE_2_TO_8_ENTRIES, MAP_TABLE_4_TO_8_BYTES, MAP_TABLE_4_TO_8_ENTRIES, MapTable,
    MapTable2To4, MapTable2To8, MapTable4To8, parse_2_to_4, parse_2_to_8, parse_4_to_8,
    reduce_4_to_2, reduce_8_to_2, reduce_8_to_4,
};
pub use segments::object_data::{
    DataType, InterlacedPixelsData, ObjectCodingMethod, ObjectDataPayload, ObjectDataSegment,
    PixelDataSubBlock, PixelDepth, PixelRun, PixelRunIter, ProgressivePixelBlock, Stuffing,
};
pub use segments::page_composition::{PageCompositionSegment, PageRegionEntry, PageState};
pub use segments::pixel_encode::{
    END_OF_LINE_CODE, code_string_data_type, encode_code_string, encode_field, interlaced_payload,
    recommended_stuffing_len,
};
pub use segments::region_composition::{
    CharacterPixelCodes, ObjectProviderFlag, ObjectType, RegionCompositionSegment, RegionDepth,
    RegionLevelOfCompatibility, RegionObjectEntry,
};
pub use segments::segment_type::SegmentType;
pub use segments::stuffing::StuffingSegment;

// Implement SegmentDef for each type
impl crate::traits::sealed::Sealed for DisplayDefinitionSegment {}
impl SegmentDef<'_> for DisplayDefinitionSegment {
    const SEGMENT_TYPE: u8 = segments::display_definition::SEGMENT_TYPE;
    const NAME: &'static str = "DISPLAY_DEFINITION";
}

impl crate::traits::sealed::Sealed for PageCompositionSegment {}

impl SegmentDef<'_> for PageCompositionSegment {
    const SEGMENT_TYPE: u8 = segments::page_composition::SEGMENT_TYPE;
    const NAME: &'static str = "PAGE_COMPOSITION";
}

impl crate::traits::sealed::Sealed for RegionCompositionSegment {}

impl SegmentDef<'_> for RegionCompositionSegment {
    const SEGMENT_TYPE: u8 = segments::region_composition::SEGMENT_TYPE;
    const NAME: &'static str = "REGION_COMPOSITION";
}

impl crate::traits::sealed::Sealed for ClutDefinitionSegment {}

impl SegmentDef<'_> for ClutDefinitionSegment {
    const SEGMENT_TYPE: u8 = segments::clut_definition::SEGMENT_TYPE;
    const NAME: &'static str = "CLUT_DEFINITION";
}

impl<'a> crate::traits::sealed::Sealed for ObjectDataSegment<'a> {}

impl<'a> SegmentDef<'a> for ObjectDataSegment<'a> {
    const SEGMENT_TYPE: u8 = segments::object_data::SEGMENT_TYPE;
    const NAME: &'static str = "OBJECT_DATA";
}

impl crate::traits::sealed::Sealed for EndOfDisplaySetSegment {}

impl SegmentDef<'_> for EndOfDisplaySetSegment {
    const SEGMENT_TYPE: u8 = segments::end_of_display_set::SEGMENT_TYPE;
    const NAME: &'static str = "END_OF_DISPLAY_SET";
}

impl crate::traits::sealed::Sealed for DisparitySignallingSegment {}

impl SegmentDef<'_> for DisparitySignallingSegment {
    const SEGMENT_TYPE: u8 = segments::disparity_signalling::SEGMENT_TYPE;
    const NAME: &'static str = "DISPARITY_SIGNALLING";
}

impl crate::traits::sealed::Sealed for AlternativeClutSegment {}

impl SegmentDef<'_> for AlternativeClutSegment {
    const SEGMENT_TYPE: u8 = segments::alternative_clut::SEGMENT_TYPE;
    const NAME: &'static str = "ALTERNATIVE_CLUT";
}

impl<'a> crate::traits::sealed::Sealed for StuffingSegment<'a> {}

impl<'a> SegmentDef<'a> for StuffingSegment<'a> {
    const SEGMENT_TYPE: u8 = segments::stuffing::SEGMENT_TYPE;
    const NAME: &'static str = "STUFFING";
}
