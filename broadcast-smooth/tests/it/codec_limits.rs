//! `CodecPrivateData` hex and attribute bounds (remote alloc-DoS defense).

use crate::TEST_MAX_HEX_LEN;
use broadcast_smooth::{SmoothManifest, SmoothParseError, hex_decode};

#[test]
fn hex_decode_accepts_exactly_the_cap_and_rejects_longer() {
    let at_cap = "0".repeat(65_536);
    assert_eq!(hex_decode(&at_cap, TEST_MAX_HEX_LEN).unwrap().len(), 32_768);
    let over_cap = "0".repeat(65_538);
    assert_eq!(
        hex_decode(&over_cap, TEST_MAX_HEX_LEN).unwrap_err(),
        SmoothParseError::CodecPrivateDataTooLong {
            len: 65_538,
            max: TEST_MAX_HEX_LEN
        }
    );
}

#[test]
fn test_limits_admit_twice_the_codec_private_data_cap() {
    assert_eq!(crate::test_limits().xml.max_attribute_bytes, 131_072);
    // A CodecPrivateData of exactly 2 * MAX chars passes the generic
    // attribute bound, so the typed CodecPrivateDataTooLong fires (not
    // TooLarge).
    let cpd = "0".repeat(131_072);
    let xml = format!(
        r#"<SmoothStreamingMedia MajorVersion="2" MinorVersion="0" TimeScale="100"><StreamIndex Type="video" Url="u"><QualityLevel Index="0" Bitrate="1" FourCC="H264" CodecPrivateData="{cpd}"/></StreamIndex></SmoothStreamingMedia>"#
    );
    assert_eq!(
        SmoothManifest::parse(&xml, crate::test_limits()).unwrap_err(),
        SmoothParseError::CodecPrivateDataTooLong {
            len: 131_072,
            max: TEST_MAX_HEX_LEN
        }
    );
}

#[test]
fn the_callers_hex_bound_is_what_is_enforced() {
    assert_eq!(
        hex_decode("00112233", 8).unwrap(),
        vec![0, 0x11, 0x22, 0x33]
    );
    assert_eq!(
        hex_decode("0011223344", 8).unwrap_err(),
        SmoothParseError::CodecPrivateDataTooLong { len: 10, max: 8 }
    );
}
