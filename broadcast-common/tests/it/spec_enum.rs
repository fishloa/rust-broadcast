//! `spec_enum!`: one table row per code drives the enum, both conversions, the
//! label and `Display`.

const RATE_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// Masked 4-bit code.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Rate: u8 & RATE_MASK {
        0 => Forbidden "forbidden",
        /// Carries its own doc.
        1 => Fps24 "24 Hz",
        10 => Fps120 "120 Hz",
        _ => Reserved,
    }
}

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Wide: u16 {
        0x0100 => Low "low",
        0xFFFF => Top "top",
        _ => Reserved,
    }
}

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ByValue: u8, name(self) {
        7 => Seven "seven",
        _ => Reserved,
    }
}

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Catch: u8 = from_code / pub(crate) to_code {
        #[default]
        0 => Zero "zero",
        _ => Other "other values",
    }
}

#[test]
fn the_catch_all_row_names_its_variant_and_label() {
    assert_eq!(Catch::from_code(4), Catch::Other(4));
    assert_eq!(Catch::Other(4).to_code(), 4);
    assert_eq!(Catch::Other(4).name(), "other values");
    assert_eq!(Catch::Other(4).to_string(), "other values(0x04)");
    assert_eq!(Catch::default(), Catch::Zero);
}

#[test]
fn name_takes_self_when_the_header_says_so() {
    let by_value: fn(ByValue) -> &'static str = ByValue::name;
    let by_ref: fn(&Rate) -> &'static str = Rate::name;
    assert_eq!(by_value(ByValue::from_u8(7)), "seven");
    assert_eq!(by_ref(&Rate::Fps24), "24 Hz");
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

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Everything: u8 & EVERYTHING_MASK = from_bits / to_bits, name(self) {
        3 => Three "three",
        _ => Reserved "reserved value",
    }
}
const EVERYTHING_MASK: u8 = 0x07;

#[test]
fn every_header_option_combines() {
    assert_eq!(Everything::from_bits(0x0B), Everything::Three);
    assert_eq!(Everything::from_bits(0x0C), Everything::Reserved(4));
    assert_eq!(Everything::Reserved(4).to_bits(), 4);
    assert_eq!(Everything::Reserved(4).name(), "reserved value");
}

broadcast_common::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Long: u32 {
        0x0001_0000 => Big "big",
        _ => Reserved,
    }
}

#[test]
fn a_u32_table_gets_u32_names() {
    assert_eq!(Long::from_u32(0x0001_0000), Long::Big);
    assert_eq!(Long::Reserved(7).to_u32(), 7);
}
