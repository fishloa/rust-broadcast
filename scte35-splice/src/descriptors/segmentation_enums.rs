//! Segmentation assignment tables — ANSI/SCTE 35 2023r1 §10.3.3.1:
//! `device_restrictions` (Table 21), `segmentation_upid_type` (Table 22), and
//! `segmentation_type_id` (Table 23).
//!
//! These map the raw wire bytes to their spec-assigned names so callers never
//! re-implement the lookup tables. Each enum round-trips via `from_*`/`u8::from`
//! and any value not in the table is carried through `Reserved(raw)` losslessly.

/// `device_restrictions` — §10.3.3.1, Table 21 (2 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[rustfmt::skip] // deliberate column-aligned discriminants
#[non_exhaustive]
pub enum DeviceRestrictions {
    /// Restricted for device group 0 (out-of-band defined).
    RestrictGroup0 = 0b00,
    /// Restricted for device group 1.
    RestrictGroup1 = 0b01,
    /// Restricted for device group 2.
    RestrictGroup2 = 0b10,
    /// No device restrictions.
    None           = 0b11,
}

const DEVICE_RESTRICTIONS_MASK: u8 = 0b11;

impl DeviceRestrictions {
    /// Decode the 2-bit field (only the low 2 bits are used).
    #[must_use]
    pub fn from_bits(v: u8) -> Self {
        match v & DEVICE_RESTRICTIONS_MASK {
            0b00 => Self::RestrictGroup0,
            0b01 => Self::RestrictGroup1,
            0b10 => Self::RestrictGroup2,
            _ => Self::None,
        }
    }

    /// The 2-bit wire value.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self as u8
    }

    /// Human-readable spec label (ANSI/SCTE 35 2023r1 Table 21).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::RestrictGroup0 => "restricted for device group 0",
            Self::RestrictGroup1 => "restricted for device group 1",
            Self::RestrictGroup2 => "restricted for device group 2",
            Self::None => "no device restrictions",
        }
    }
}
broadcast_core::impl_spec_display!(DeviceRestrictions);

broadcast_core::spec_enum! {
    /// `segmentation_upid_type` — §10.3.3.1, Table 22 (8 bits).
    ///
    /// Unrecognised / reserved values are carried as [`SegmentationUpidType::Reserved`]
    /// so the wire byte round-trips.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum SegmentationUpidType: u8 {
        0x00 => NotUsed "Not Used",
        0x01 => UserDefinedDeprecated "User Defined (deprecated)",
        0x02 => Isci "ISCI",
        0x03 => AdId "Ad-ID",
        0x04 => Umid "UMID",
        0x05 => IsanDeprecated "ISAN (deprecated)",
        0x06 => Isan "ISAN",
        0x07 => Tid "TID",
        0x08 => Ti "TI",
        0x09 => Adi "ADI",
        0x0A => Eidr "EIDR",
        0x0B => AtscContentIdentifier "ATSC Content Identifier",
        0x0C => Mpu "MPU()",
        0x0D => Mid "MID()",
        0x0E => AdsInformation "ADS Information",
        0x0F => Uri "URI",
        0x10 => Uuid "UUID",
        0x11 => Scr "SCR",
        _ => Reserved "reserved" ("Any reserved / future value (0x12..=0xFF), carried verbatim."),
    }
}

broadcast_core::spec_enum! {
    /// `segmentation_type_id` — §10.3.3.1, Table 23 (8 bits).
    ///
    /// Unrecognised / reserved values are carried as
    /// [`SegmentationTypeId::Reserved`] so the wire byte round-trips.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum SegmentationTypeId: u8 {
        0x00 => NotIndicated "Not Indicated",
        0x01 => ContentIdentification "Content Identification",
        0x02 => Private "Private",
        0x10 => ProgramStart "Program Start",
        0x11 => ProgramEnd "Program End",
        0x12 => ProgramEarlyTermination "Program Early Termination",
        0x13 => ProgramBreakaway "Program Breakaway",
        0x14 => ProgramResumption "Program Resumption",
        0x15 => ProgramRunoverPlanned "Program Runover Planned",
        0x16 => ProgramRunoverUnplanned "Program Runover Unplanned",
        0x17 => ProgramOverlapStart "Program Overlap Start",
        0x18 => ProgramBlackoutOverride "Program Blackout Override",
        0x19 => ProgramJoin "Program Join",
        0x1A => ProgramImmediateResumption "Program Immediate Resumption",
        0x20 => ChapterStart "Chapter Start",
        0x21 => ChapterEnd "Chapter End",
        0x22 => BreakStart "Break Start",
        0x23 => BreakEnd "Break End",
        0x24 => OpeningCreditStart "Opening Credit Start",
        0x25 => OpeningCreditEnd "Opening Credit End",
        0x26 => ClosingCreditStart "Closing Credit Start",
        0x27 => ClosingCreditEnd "Closing Credit End",
        0x30 => ProviderAdvertisementStart "Provider Advertisement Start",
        0x31 => ProviderAdvertisementEnd "Provider Advertisement End",
        0x32 => DistributorAdvertisementStart "Distributor Advertisement Start",
        0x33 => DistributorAdvertisementEnd "Distributor Advertisement End",
        0x34 => ProviderPlacementOpportunityStart "Provider Placement Opportunity Start",
        0x35 => ProviderPlacementOpportunityEnd "Provider Placement Opportunity End",
        0x36 => DistributorPlacementOpportunityStart "Distributor Placement Opportunity Start",
        0x37 => DistributorPlacementOpportunityEnd "Distributor Placement Opportunity End",
        0x38 => ProviderOverlayPlacementOpportunityStart "Provider Overlay Placement Opportunity Start",
        0x39 => ProviderOverlayPlacementOpportunityEnd "Provider Overlay Placement Opportunity End",
        0x3A => DistributorOverlayPlacementOpportunityStart "Distributor Overlay Placement Opportunity Start",
        0x3B => DistributorOverlayPlacementOpportunityEnd "Distributor Overlay Placement Opportunity End",
        0x3C => ProviderPromoStart "Provider Promo Start",
        0x3D => ProviderPromoEnd "Provider Promo End",
        0x3E => DistributorPromoStart "Distributor Promo Start",
        0x3F => DistributorPromoEnd "Distributor Promo End",
        0x40 => UnscheduledEventStart "Unscheduled Event Start",
        0x41 => UnscheduledEventEnd "Unscheduled Event End",
        0x42 => AlternateContentOpportunityStart "Alternate Content Opportunity Start",
        0x43 => AlternateContentOpportunityEnd "Alternate Content Opportunity End",
        0x44 => ProviderAdBlockStart "Provider Ad Block Start",
        0x45 => ProviderAdBlockEnd "Provider Ad Block End",
        0x46 => DistributorAdBlockStart "Distributor Ad Block Start",
        0x47 => DistributorAdBlockEnd "Distributor Ad Block End",
        0x50 => NetworkStart "Network Start",
        0x51 => NetworkEnd "Network End",
        _ => Reserved "reserved" ("Any reserved / unassigned value, carried verbatim."),
    }
}

#[rustfmt::skip] // mirror the column-aligned enum above
impl SegmentationTypeId {
    /// True for the eight types that may carry the optional `sub_segment_num`
    /// / `sub_segments_expected` pair: the Provider and Distributor
    /// Advertisement, Placement Opportunity, Overlay Placement Opportunity and
    /// Ad Block `Start` types.
    ///
    /// The standard's two tables disagree for `0x3C` (Provider Promo Start) and
    /// `0x3E` (Distributor Promo Start):
    /// - Table 20 (§10.3.3, `private/specs-verified/scte/scte35-splice/descriptors/scte_35/segmentation-descriptor-1033-table-20-pdf-pp-68-79.md`)
    ///   gates the appendix on `0x34`, `0x30`, `0x32`, `0x36`, `0x38`, `0x3A`,
    ///   `0x44` and `0x46` only, so it excludes `0x3C` and `0x3E`.
    /// - Table 23 (§10.3.3.1, same file) marks `0x3C` and `0x3E` as
    ///   `sub_segment_num` / `sub_segments_expected` "0 or Non-zero", so it
    ///   includes them.
    ///
    /// Writing follows the syntax table (Table 20): [`Self::ProviderPromoStart`]
    /// and [`Self::DistributorPromoStart`] report `false`, so
    /// `Serialize::serialize_into` on
    /// [`SegmentationDescriptor`](crate::descriptors::SegmentationDescriptor)
    /// refuses a `sub_segments` appendix on them. Reading is unaffected by this
    /// predicate: a wire descriptor is parsed by `descriptor_length`, and two
    /// bytes that follow `segments_expected` on a type reporting `false` are
    /// carried verbatim in
    /// [`SegmentationDescriptor::trailing`](crate::descriptors::SegmentationDescriptor::trailing),
    /// never dropped, so both forms round-trip byte-exactly. (threefive
    /// 2026.11.25 follows Table 20 too and loses such a pair on re-encode; this
    /// crate does not.)
    #[must_use]
    pub fn has_sub_segments(self) -> bool {
        matches!(
            self,
            Self::ProviderAdvertisementStart
                | Self::DistributorAdvertisementStart
                | Self::ProviderPlacementOpportunityStart
                | Self::DistributorPlacementOpportunityStart
                | Self::ProviderOverlayPlacementOpportunityStart
                | Self::DistributorOverlayPlacementOpportunityStart
                | Self::ProviderAdBlockStart
                | Self::DistributorAdBlockStart
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upid_type_round_trips_all_bytes() {
        for v in 0u8..=255 {
            assert_eq!(SegmentationUpidType::from_u8(v).to_u8(), v);
        }
    }

    #[test]
    fn type_id_round_trips_all_bytes() {
        for v in 0u8..=255 {
            assert_eq!(SegmentationTypeId::from_u8(v).to_u8(), v);
        }
    }

    #[test]
    fn device_restrictions_round_trips() {
        for v in 0u8..=3 {
            assert_eq!(DeviceRestrictions::from_bits(v).bits(), v);
        }
    }

    #[test]
    fn named_values_match_spec() {
        assert_eq!(
            SegmentationTypeId::ProviderPlacementOpportunityStart.to_u8(),
            0x34
        );
        assert_eq!(SegmentationUpidType::Mpu.to_u8(), 0x0C);
    }

    #[test]
    fn has_sub_segments_is_exactly_the_eight_table_20_types() {
        const SUB_SEGMENT_TYPES: [u8; 8] = [0x30, 0x32, 0x34, 0x36, 0x38, 0x3A, 0x44, 0x46];
        for v in 0..=u8::MAX {
            assert_eq!(
                SegmentationTypeId::from_u8(v).has_sub_segments(),
                SUB_SEGMENT_TYPES.contains(&v),
                "segmentation_type_id {v:#04x}"
            );
        }
    }
}
