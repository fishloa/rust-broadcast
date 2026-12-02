//! Pins the `Display` text of every error kind in this crate.
//!
//! The strings here were captured from the `thiserror` derives that used to
//! produce them, before the hand-written impls in `error.rs` and `bits.rs`
//! replaced those derives. A change to any message is a change to observable
//! output and must fail this test.

use broadcast_core::bits::BitError;
use broadcast_core::error::{
    BufferTooShort, CrcMismatch, FieldOverflow, InvalidField, InvalidSync, InvalidValue,
    LengthMismatch, OutputBufferTooSmall, ReservedBits, UnsupportedVersion,
};

#[test]
fn buffer_too_short_display() {
    assert_eq!(
        BufferTooShort::new(4, 1, "PAT").to_string(),
        "buffer too short: need 4 bytes, have 1 (while parsing PAT)"
    );
}

#[test]
fn output_buffer_too_small_display() {
    assert_eq!(
        OutputBufferTooSmall::new(4, 1, "Frame").to_string(),
        "output buffer too small: need 4, have 1 (while serializing Frame)"
    );
}

#[test]
fn field_overflow_display() {
    assert_eq!(
        FieldOverflow::new("section_length", 5000, 4095).to_string(),
        "section_length = 5000 exceeds the field maximum 4095"
    );
}

#[test]
fn crc_mismatch_display() {
    assert_eq!(
        CrcMismatch::new("PSM", 0xAB, 0xCD).to_string(),
        "PSM CRC-32 mismatch: computed 0x000000ab, expected 0x000000cd"
    );
}

#[test]
fn invalid_sync_display() {
    assert_eq!(
        InvalidSync::new("TS sync byte", 0x47, 0).to_string(),
        "invalid TS sync byte: expected 0x47, got 0x0"
    );
}

#[test]
fn reserved_bits_display() {
    assert_eq!(
        ReservedBits::new("reserved", 0x7, 0x2).to_string(),
        "reserved field reserved must be 0x7, found 0x2"
    );
}

#[test]
fn invalid_value_display() {
    assert_eq!(
        InvalidValue::new("version", 9, "out of range").to_string(),
        "field version value 9 invalid: out of range"
    );
}

#[test]
fn invalid_field_display() {
    assert_eq!(
        InvalidField::new("pts", "missing").to_string(),
        "invalid field pts: missing"
    );
}

#[test]
fn unsupported_version_display() {
    assert_eq!(
        UnsupportedVersion::new("RTP", 1).to_string(),
        "unsupported RTP version 1"
    );
}

#[test]
fn length_mismatch_display() {
    assert_eq!(
        LengthMismatch::new("APDU", 9, 7).to_string(),
        "length mismatch for APDU: declared 9, actual 7"
    );
}

#[test]
fn bit_error_displays_as_the_kind_it_carries() {
    let short = BufferTooShort::new(3, 0, "field");
    assert_eq!(
        BitError::BufferTooShort(short).to_string(),
        short.to_string()
    );
    let out = OutputBufferTooSmall::new(3, 0, "field");
    assert_eq!(
        BitError::OutputBufferTooSmall(out).to_string(),
        out.to_string()
    );
    let invalid = InvalidValue::new("field", 65, "field wider than 64 bits");
    assert_eq!(
        BitError::InvalidValue(invalid).to_string(),
        invalid.to_string()
    );
    let overflow = FieldOverflow::new("field", 0x1FF, 0xFF);
    assert_eq!(
        BitError::FieldOverflow(overflow).to_string(),
        overflow.to_string()
    );
}
