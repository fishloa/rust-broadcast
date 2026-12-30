//! `spec_enum!`: one table row per code drives the enum, both conversions, the
//! label and `Display`.

const RATE_MASK: u8 = 0x0F;

broadcast_core::spec_enum! {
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

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Wide: u16 {
        0x0100 => Low "low",
        0xFFFF => Top "top",
        _ => Reserved,
    }
}

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ByValue: u8, name(self) {
        7 => Seven "seven",
        _ => Reserved,
    }
}

broadcast_core::spec_enum! {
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

broadcast_core::spec_enum! {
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

broadcast_core::spec_enum! {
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

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Segment: u8 {
        0x80        => EndOfDisplaySet "end of display set",
        0x81..=0xEF => PrivateData "private data",
        0xFF        => Stuffing "stuffing",
        _           => Reserved,
    }
}

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Halves: u8 {
        0x00..=0x7F => DvbReserved "DVB reserved",
        0x80..=0xFF => UserDefined "user defined",
    }
}

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MaskedRange: u8 & MASKED_RANGE_MASK {
        0 => Zero "zero",
        2..=5 => Span "span",
        _ => Reserved,
    }
}
const MASKED_RANGE_MASK: u8 = 0x0F;

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WideRange: u16 = from_wide / to_wide {
        0x0100..=0x01FF => Block "block",
        _ => Reserved,
    }
}

#[test]
fn a_range_row_carries_the_code() {
    assert_eq!(Segment::from_u8(0x80), Segment::EndOfDisplaySet);
    assert_eq!(Segment::from_u8(0x81), Segment::PrivateData(0x81));
    assert_eq!(Segment::from_u8(0xEF), Segment::PrivateData(0xEF));
    assert_eq!(Segment::from_u8(0xF0), Segment::Reserved(0xF0));
    assert_eq!(Segment::from_u8(0xFF), Segment::Stuffing);
    assert_eq!(Segment::PrivateData(0x90).to_u8(), 0x90);
    assert_eq!(Segment::PrivateData(0x90).name(), "private data");
    assert_eq!(Segment::PrivateData(0x90).to_string(), "private data(0x90)");
    assert_eq!(Segment::EndOfDisplaySet.to_string(), "end of display set");
}

#[test]
fn every_code_round_trips_through_a_range_table() {
    for code in 0..=u8::MAX {
        assert_eq!(Segment::from_u8(code).to_u8(), code);
        assert_eq!(Halves::from_u8(code).to_u8(), code);
    }
}

#[test]
fn a_table_that_covers_every_code_needs_no_reserved_row() {
    assert_eq!(Halves::from_u8(0x7F), Halves::DvbReserved(0x7F));
    assert_eq!(Halves::from_u8(0x80), Halves::UserDefined(0x80));
    assert_eq!(Halves::UserDefined(0x80).name(), "user defined");
    assert_eq!(Halves::DvbReserved(3).to_string(), "DVB reserved(0x03)");
}

#[test]
fn a_range_is_read_after_the_mask() {
    assert_eq!(MaskedRange::from_u8(0x33), MaskedRange::Span(3));
    assert_eq!(MaskedRange::from_u8(0x16), MaskedRange::Reserved(6));
    assert_eq!(MaskedRange::Span(5).to_u8(), 5);
}

#[test]
fn a_wide_range_has_its_own_function_names() {
    assert_eq!(WideRange::from_wide(0x0180), WideRange::Block(0x0180));
    assert_eq!(WideRange::from_wide(0x0200), WideRange::Reserved(0x0200));
    assert_eq!(WideRange::Block(0x0101).to_wide(), 0x0101);
}

#[test]
fn a_hand_built_variant_out_of_range_reads_back_as_the_owner() {
    let odd = Segment::PrivateData(0x05);
    assert_eq!(odd.to_u8(), 0x05);
    assert_eq!(Segment::from_u8(odd.to_u8()), Segment::Reserved(0x05));
}

broadcast_core::spec_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Documented: u8 {
        1 => One "one",
        _ => Unknown "unknown" ("Outside the table, carried as written."),
    }
}

#[test]
fn the_catch_all_row_may_carry_a_doc_sentence() {
    assert_eq!(Documented::from_u8(9), Documented::Unknown(9));
    assert_eq!(Documented::Unknown(9).name(), "unknown");
}
