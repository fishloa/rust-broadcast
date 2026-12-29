//! Content_time_base_indicator — ISO/IEC 13818-1 §2.6.57, Table 2-85.
//!
//! 4-bit field in the content_labeling_descriptor that selects the
//! time-base semantics for the associated content.

broadcast_core::spec_enum! {
    /// Content_time_base_indicator values (Table 2-85).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum ContentTimeBaseIndicator: u8, name(self) {
        /// No content time base defined in this descriptor.
        0 => None "none",
        /// STC (System Time Clock).
        1 => Stc "STC",
        /// NPT (Normal Play Time).
        2 => Npt "NPT",
        3..=7 => Reserved "reserved",
        _ => Private "private",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_values() {
        for v in 0u8..=15 {
            let indicator = ContentTimeBaseIndicator::from_u8(v);
            assert_eq!(indicator.to_u8(), v, "value {v} round-trip mismatch");
        }
    }
}
