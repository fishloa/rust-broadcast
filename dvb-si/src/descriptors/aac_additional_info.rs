//! MPEG-2_AAC_additional_information — ISO/IEC 13818-1 §2.6.69, Table 2-95.
//!
//! Indicates whether and how AAC data with Bandwidth Extension is present.

broadcast_common::spec_enum! {
    /// MPEG-2_AAC_additional_information field values (Table 2-95).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum AacAdditionalInfo: u8 = pub from_u8 / pub to_u8 / name(self) {
        /// AAC data according to ISO/IEC 13818-7:2006.
        0x00 => AacData "AAC data",
        /// AAC data with Bandwidth Extension data present.
        0x01 => AacWithBandwidthExtension "AAC with bandwidth extension",
        _ => Reserved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn labels_match_table_2_95() {
        assert_eq!(AacAdditionalInfo::AacData.name(), "AAC data");
        assert_eq!(
            AacAdditionalInfo::AacWithBandwidthExtension.name(),
            "AAC with bandwidth extension"
        );
        assert_eq!(AacAdditionalInfo::Reserved(0x02).name(), "reserved");
        assert_eq!(AacAdditionalInfo::AacData.to_string(), "AAC data");
        assert_eq!(
            AacAdditionalInfo::Reserved(0x02).to_string(),
            "reserved(0x02)"
        );
    }
}
