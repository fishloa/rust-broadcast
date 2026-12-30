//! Metadata_format — ISO/IEC 13818-1 §2.6.59, Table 2-87.
//!
//! 8-bit field that identifies the metadata encoding format.

broadcast_core::spec_enum! {
    /// Metadata_format values (Table 2-87).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum MetadataFormat: u8, name(self) {
        0x00..=0x0F => Reserved0 "reserved",
        /// ISO/IEC 15938-1 TeM.
        0x10 => TeM "TeM",
        /// ISO/IEC 15938-1 BiM.
        0x11 => BiM "BiM",
        0x12..=0x3E => Reserved1 "reserved",
        /// Defined by metadata application format.
        0x3F => AppFormat "app format",
        /// Private use.
        0x40..=0xFE => Private "private",
        /// Defined by metadata_format_identifier field.
        0xFF => Identifier "identifier",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn round_trip_values() {
        let values = [0x00u8, 0x05, 0x10, 0x11, 0x20, 0x3F, 0x80, 0xFE, 0xFF];
        for v in values {
            let mf = MetadataFormat::from_u8(v);
            assert_eq!(mf.to_u8(), v, "value 0x{v:02X} round-trip mismatch");
        }
    }

    #[test]
    fn labels_match_table_2_87() {
        assert_eq!(MetadataFormat::Reserved0(0x00).name(), "reserved");
        assert_eq!(MetadataFormat::TeM.name(), "TeM");
        assert_eq!(MetadataFormat::BiM.name(), "BiM");
        assert_eq!(MetadataFormat::Reserved1(0x20).name(), "reserved");
        assert_eq!(MetadataFormat::AppFormat.name(), "app format");
        assert_eq!(MetadataFormat::Private(0x80).name(), "private");
        assert_eq!(MetadataFormat::Identifier.name(), "identifier");
        assert_eq!(
            MetadataFormat::Reserved1(0x20).to_string(),
            "reserved(0x20)"
        );
        assert_eq!(MetadataFormat::Private(0x80).to_string(), "private(0x80)");
    }
}
