//! `spec_enum!`: one table row per code drives the enum, both conversions, the
//! label and `Display`.

broadcast_common::spec_enum! {
    /// Masked 4-bit code.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Rate: u8 = from_u8 & 0x0F / to_u8 {
        0 => Forbidden "forbidden",
        /// Carries its own doc.
        1 => Fps24 "24 Hz",
        10 => Fps120 "120 Hz",
        _ => Reserved,
    }
}

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Wide: u16 = pub(crate) from_u16 / pub(crate) to_u16 {
        0x0100 => Low "low",
        0xFFFF => Top "top",
        _ => Reserved,
    }
}

#[test]
fn every_listed_code_round_trips_and_is_labelled() {
    assert_eq!(Rate::from_u8(0), Rate::Forbidden);
    assert_eq!(Rate::from_u8(10), Rate::Fps120);
    for code in 0..=u8::MAX {
        assert_eq!(Rate::from_u8(code).to_u8(), code & 0x0F);
    }
    assert_eq!(Rate::Fps24.name(), "24 Hz");
    assert_eq!(Rate::Fps24.to_string(), "24 Hz");
}

#[test]
fn unlisted_codes_are_reserved_and_carry_the_masked_value() {
    assert_eq!(Rate::from_u8(0x2B), Rate::Reserved(0x0B));
    assert_eq!(Rate::Reserved(0x0B).name(), "reserved");
    assert_eq!(Rate::Reserved(0x0B).to_string(), "reserved(0x0B)");
}

#[test]
fn wide_codes_are_lossless_without_a_mask() {
    for code in [0, 1, 0x00FF, 0x0100, 0x0101, 0xFFFE, 0xFFFF] {
        assert_eq!(Wide::from_u16(code).to_u16(), code);
    }
    assert_eq!(Wide::from_u16(0xFFFF), Wide::Top);
    assert_eq!(Wide::Reserved(5).to_string(), "reserved(0x05)");
}

const FROM_IS_CONST: Rate = Rate::from_u8(1);

#[test]
fn conversions_are_const() {
    assert_eq!(FROM_IS_CONST, Rate::Fps24);
}
