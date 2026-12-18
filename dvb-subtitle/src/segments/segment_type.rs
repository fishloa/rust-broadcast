//! Segment type codes — ETSI EN 300 743 Table 7
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/07-segment-types.md`).

/// `segment_type` of the generic subtitling segment header (Table 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SegmentType {
    /// Page composition segment (§7.2.2).
    PageComposition,
    /// Region composition segment (§7.2.3).
    RegionComposition,
    /// CLUT definition segment (§7.2.4).
    ClutDefinition,
    /// Object data segment (§7.2.5).
    ObjectData,
    /// Display definition segment (§7.2.1).
    DisplayDefinition,
    /// Disparity signalling segment (§7.2.7).
    DisparitySignalling,
    /// Alternative CLUT segment (§7.2.8).
    AlternativeClut,
    /// End of display set segment (§7.2.6).
    EndOfDisplaySet,
    /// Stuffing.
    Stuffing,
    /// Private data (Table 7: `0x81 - 0xEF`).
    PrivateData(u8),
    /// Reserved for future use (Table 7: `0x17 - 0x7F`, and all other values).
    Reserved(u8),
}

impl SegmentType {
    /// The typed type for a `segment_type` byte (Table 7).
    #[must_use]
    pub const fn from_u8(code: u8) -> Self {
        match code {
            0x10 => Self::PageComposition,
            0x11 => Self::RegionComposition,
            0x12 => Self::ClutDefinition,
            0x13 => Self::ObjectData,
            0x14 => Self::DisplayDefinition,
            0x15 => Self::DisparitySignalling,
            0x16 => Self::AlternativeClut,
            0x80 => Self::EndOfDisplaySet,
            0xFF => Self::Stuffing,
            0x81..=0xEF => Self::PrivateData(code),
            _ => Self::Reserved(code),
        }
    }

    /// The `segment_type` byte of this type.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::PageComposition => 0x10,
            Self::RegionComposition => 0x11,
            Self::ClutDefinition => 0x12,
            Self::ObjectData => 0x13,
            Self::DisplayDefinition => 0x14,
            Self::DisparitySignalling => 0x15,
            Self::AlternativeClut => 0x16,
            Self::EndOfDisplaySet => 0x80,
            Self::Stuffing => 0xFF,
            Self::PrivateData(code) | Self::Reserved(code) => code,
        }
    }

    /// The Table 7 segment type name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::PageComposition => "page_composition",
            Self::RegionComposition => "region_composition",
            Self::ClutDefinition => "clut_definition",
            Self::ObjectData => "object_data",
            Self::DisplayDefinition => "display_definition",
            Self::DisparitySignalling => "disparity_signalling",
            Self::AlternativeClut => "alternative_clut",
            Self::EndOfDisplaySet => "end_of_display_set",
            Self::Stuffing => "stuffing",
            Self::PrivateData(_) => "private_data",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SegmentType, PrivateData, Reserved);
