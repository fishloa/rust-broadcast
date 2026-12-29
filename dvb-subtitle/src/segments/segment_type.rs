//! Segment type codes — ETSI EN 300 743 Table 7
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/07-segment-types.md`).

broadcast_core::spec_enum! {
    /// `segment_type` of the generic subtitling segment header (Table 7).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum SegmentType: u8 {
        /// Page composition segment (§7.2.2).
        0x10 => PageComposition "page_composition",
        /// Region composition segment (§7.2.3).
        0x11 => RegionComposition "region_composition",
        /// CLUT definition segment (§7.2.4).
        0x12 => ClutDefinition "clut_definition",
        /// Object data segment (§7.2.5).
        0x13 => ObjectData "object_data",
        /// Display definition segment (§7.2.1).
        0x14 => DisplayDefinition "display_definition",
        /// Disparity signalling segment (§7.2.7).
        0x15 => DisparitySignalling "disparity_signalling",
        /// Alternative CLUT segment (§7.2.8).
        0x16 => AlternativeClut "alternative_clut",
        /// End of display set segment (§7.2.6).
        0x80 => EndOfDisplaySet "end_of_display_set",
        0xFF => Stuffing "stuffing",
        /// Private data (Table 7: `0x81 - 0xEF`).
        0x81..=0xEF => PrivateData "private_data",
        _ => Reserved "reserved" ("Reserved for future use (Table 7: `0x17 - 0x7F`, and all other values)."),
    }
}

