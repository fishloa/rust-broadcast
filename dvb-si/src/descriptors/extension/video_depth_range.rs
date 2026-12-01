//! Video Depth Range Descriptor — ETSI EN 300 468 §6.4.16.1 (tag_extension 0x10).
use super::*;
use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};

/// Range type — ETSI EN 300 468 §6.4.16.1 Table 161
/// (`private/specs-verified/dvb/dvb-si/enums/en_300_468/161-range-type-coding.md`).
///
/// 8-bit field. Selects the interpretation of the `range_selector` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RangeType {
    /// `0x00` — production disparity hint (`production_disparity_hint_info()`).
    ProductionDisparityHint,
    /// `0x01` — multi-region disparity Supplemental Enhancement Information (SEI) present.
    MultiRegionSei,
    /// `0x02`–`0xFF` — reserved for future use.
    Reserved(u8),
}

impl RangeType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::ProductionDisparityHint,
            0x01 => Self::MultiRegionSei,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::ProductionDisparityHint => 0x00,
            Self::MultiRegionSei => 0x01,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns the spec token for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::ProductionDisparityHint => "production disparity hint",
            Self::MultiRegionSei => "multi-region SEI",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(RangeType, Reserved);

impl<'a> ExtensionBodyDef<'a> for VideoDepthRange<'a> {
    const TAG_EXTENSION: u8 = 0x10;
    const NAME: &'static str = "VIDEO_DEPTH_RANGE";
}

/// One depth range entry (Table 160 inner loop).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct DepthRange<'a> {
    /// range_type(8) — Table 161 — [`RangeType`].
    pub range_type: RangeType,
    /// Body interpreted by `range_type`.
    pub body: DepthRangeBody<'a>,
}

/// Body of a [`DepthRange`], keyed on `range_type` (Table 161).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub enum DepthRangeBody<'a> {
    /// `0x00` — production_disparity_hint_info() (Table 162).
    /// Two 12-bit two's-complement signed values packed into 3 bytes.
    ProductionDisparityHint {
        /// video_max_disparity_hint (12 tcimsbf).
        max: i16,
        /// video_min_disparity_hint (12 tcimsbf).
        min: i16,
    },
    /// `0x01` — multi-region SEI present (empty body).
    MultiRegionSei,
    /// Any other `range_type`: raw `range_selector` bytes.
    #[cfg_attr(feature = "serde", serde(borrow))]
    Other(&'a [u8]),
}

/// video_depth_range body (Table 160) — fully typed loop.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct VideoDepthRange<'a> {
    /// Depth range entries in wire order.
    pub ranges: Vec<DepthRange<'a>>,
}

/// Sign-extend a 12-bit two's-complement value to `i16` (bit 11 is the sign).
fn sext12(v: u16) -> i16 {
    if v & DISPARITY_SIGN_BIT != 0 {
        (v | DISPARITY_SIGN_EXTEND) as i16
    } else {
        v as i16
    }
}

impl<'a> Parse<'a> for VideoDepthRange<'a> {
    type Error = crate::error::Error;
    fn parse(sel: &'a [u8]) -> Result<Self> {
        let mut pos = 0;
        let mut ranges = Vec::new();
        loop {
            if pos == sel.len() {
                break;
            }
            // Need at least range_type + range_length (Table 160).
            if sel.len() - pos < VD_RANGE_HDR_LEN {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort {
                        need: pos + VD_RANGE_HDR_LEN,
                        have: sel.len(),
                        what: "video_depth_range body",
                    },
                ));
            }
            let range_type = RangeType::from_u8(sel[pos]);
            let range_length = sel[pos + 1] as usize;
            pos += VD_RANGE_HDR_LEN;
            need_in(sel, pos + range_length, "video_depth_range body")?;
            let body = match range_type {
                // Table 161: production_disparity_hint_info() — Table 162.
                RangeType::ProductionDisparityHint if range_length >= VD_DISPARITY_LEN => {
                    // Two 12-bit tcimsbf values packed into 3 bytes (b0..b2):
                    let b0 = sel[pos];
                    let b1 = sel[pos + 1];
                    let b2 = sel[pos + HINT_THIRD_OFFSET];
                    let max = sext12(
                        (u16::from(b0) << DISPARITY_HIGH_SHIFT)
                            | (u16::from(b1) >> DISPARITY_HIGH_SHIFT),
                    );
                    let min = sext12(
                        ((u16::from(b1) & DISPARITY_NIBBLE_MASK) << DISPARITY_LOW_SHIFT)
                            | u16::from(b2),
                    );
                    if range_length == VD_DISPARITY_LEN {
                        DepthRangeBody::ProductionDisparityHint { max, min }
                    } else {
                        // Longer than the 3-byte hint: keep the whole
                        // range_selector verbatim as `Other` so the tail is
                        // neither dropped nor an error (r03-W9).
                        DepthRangeBody::Other(&sel[pos..pos + range_length])
                    }
                }
                RangeType::ProductionDisparityHint => {
                    return Err(invalid(
                        "video_depth_range: production_disparity_hint requires 3+ bytes",
                    ));
                }
                // Table 160: `/* empty */`. A non-empty body (slack seen in
                // the wild) is preserved verbatim as `Other` (r03-W9).
                RangeType::MultiRegionSei if range_length == 0 => DepthRangeBody::MultiRegionSei,
                // Any other range_type: raw range_selector bytes.
                _ => DepthRangeBody::Other(&sel[pos..pos + range_length]),
            };
            ranges.push(DepthRange { range_type, body });
            pos += range_length;
        }
        Ok(VideoDepthRange { ranges })
    }
}

/// 12-bit two's-complement bounds for disparity hints.
const DISPARITY_MIN: i16 = 2048;
const DISPARITY_MAX: i16 = 2047;
/// Sign bit of a 12-bit two's-complement value.
const DISPARITY_SIGN_BIT: u16 = 0x0800;
/// Sign extension for a negative 12-bit two's-complement value.
const DISPARITY_SIGN_EXTEND: u16 = 0xF000;
/// Mask of the 12-bit disparity field.
const DISPARITY_FIELD_MASK: u16 = 0x0FFF;
/// Offset of the third disparity-hint byte within the hint.
const HINT_THIRD_OFFSET: usize = 2;
/// Offset of the second disparity-hint byte after `range_type`/`range_length`.
const VD_HINT_SECOND_OFFSET: usize = VD_RANGE_HDR_LEN + 1;
/// Offset of the third disparity-hint byte.
const VD_HINT_THIRD_OFFSET: usize = VD_RANGE_HDR_LEN + 2;
/// Shift of the max value's high byte.
const DISPARITY_HIGH_SHIFT: u16 = 4;
/// Mask of a 4-bit nibble.
const DISPARITY_NIBBLE_MASK: u16 = 0x000F;
/// Shift of the min value's high nibble.
const DISPARITY_LOW_SHIFT: u16 = 8;

/// Check a 12-bit two's-complement disparity value fits its field.
fn disparity_bits(value: i16, field: &'static str) -> Result<u16> {
    if !(-DISPARITY_MIN..=DISPARITY_MAX).contains(&value) {
        return Err(Error::ValueOutOfRange {
            field,
            reason: "outside 12-bit two's-complement range -2048..=2047",
        });
    }
    Ok(value as u16 & DISPARITY_FIELD_MASK)
}

impl Serialize for VideoDepthRange<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        self.ranges
            .iter()
            .map(|r| {
                VD_RANGE_HDR_LEN
                    + match &r.body {
                        DepthRangeBody::ProductionDisparityHint { .. } => VD_DISPARITY_LEN,
                        DepthRangeBody::MultiRegionSei => 0,
                        DepthRangeBody::Other(s) => s.len(),
                    }
            })
            .sum()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "VideoDepthRange")?;
        let mut p = 0;
        for r in &self.ranges {
            buf[p] = r.range_type.to_u8();
            match &r.body {
                DepthRangeBody::ProductionDisparityHint { max, min } => {
                    // Table 162: two 12-bit tcimsbf values packed into 3 bytes.
                    buf[p + 1] = VD_DISPARITY_LEN as u8;
                    // Values are 12-bit two's-complement held in an i16;
                    // anything outside -2048..=2047 has no wire encoding
                    // (r03-W3).
                    let max_bits = disparity_bits(*max, "max_tcimsbf")?;
                    let min_bits = disparity_bits(*min, "min_tcimsbf")?;
                    buf[p + VD_RANGE_HDR_LEN] = (max_bits >> DISPARITY_HIGH_SHIFT) as u8;
                    buf[p + VD_HINT_SECOND_OFFSET] = (((max_bits & DISPARITY_NIBBLE_MASK)
                        << DISPARITY_HIGH_SHIFT)
                        | ((min_bits >> DISPARITY_LOW_SHIFT) & DISPARITY_NIBBLE_MASK))
                        as u8;
                    buf[p + VD_HINT_THIRD_OFFSET] = min_bits as u8;
                    p += VD_RANGE_HDR_LEN + VD_DISPARITY_LEN;
                }
                DepthRangeBody::MultiRegionSei => {
                    buf[p + 1] = 0;
                    p += VD_RANGE_HDR_LEN;
                }
                DepthRangeBody::Other(s) => {
                    buf[p + 1] = broadcast_core::len::fit_u8(s.len(), "depth_range_length")?;
                    buf[p + VD_RANGE_HDR_LEN..p + VD_RANGE_HDR_LEN + s.len()].copy_from_slice(s);
                    p += VD_RANGE_HDR_LEN + s.len();
                }
            }
        }
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::extension::test_support::*;
    use crate::descriptors::extension::{ExtensionBody, ExtensionDescriptor, ExtensionTag};
    use alloc::vec;

    #[test]
    fn parse_video_depth_range_two_entries_round_trip() {
        // Two depth ranges in one selector:
        //   entry 1: range_type 0x00, range_length 3, disparity max=100 min=-50
        //   entry 2: range_type 0x05, range_length 2, raw [0xAA, 0xBB]
        // max=100 -> 0x0074 bits -> sext12=100; min=-50 -> 0x0032 bits,
        // two's complement of 50 is 0x0FCE, sext12 -> -50.
        let max_val: i16 = 100;
        let min_val: i16 = -50;
        let max_b = max_val as u16 & 0x0FFF; // 0x0064
        let min_b = min_val as u16 & 0x0FFF; // 0x0FCE
        let sel = [
            0x00,
            0x03,
            (max_b >> 4) as u8,
            (((max_b & 0x0F) << 4) | ((min_b >> 8) & 0x0F)) as u8,
            min_b as u8,
            0x05,
            0x02,
            0xAA,
            0xBB,
        ];
        let bytes = wrap(0x10, &sel);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.kind(), Some(ExtensionTag::VideoDepthRange));
        match &d.body {
            ExtensionBody::VideoDepthRange(b) => {
                assert_eq!(b.ranges.len(), 2);
                assert_eq!(b.ranges[0].range_type, RangeType::ProductionDisparityHint);
                match &b.ranges[0].body {
                    DepthRangeBody::ProductionDisparityHint { max, min } => {
                        assert_eq!(*max, 100);
                        assert_eq!(*min, -50);
                    }
                    _ => panic!("expected ProductionDisparityHint"),
                }
                assert_eq!(b.ranges[1].range_type, RangeType::Reserved(0x05));
                match &b.ranges[1].body {
                    DepthRangeBody::Other(s) => assert_eq!(s, &[0xAA, 0xBB]),
                    _ => panic!("expected Other"),
                }
            }
            other => panic!("expected VideoDepthRange, got {other:?}"),
        }
        // parse → serialize → parse round-trip (byte-identical)
        round_trip(&d);
    }

    #[test]
    fn parse_video_depth_range_negative_edge_round_trip() {
        // ProductionDisparityHint with max=-1 (0x0FFF), min=0
        let max_val: i16 = -1;
        let min_val: i16 = 0;
        let max_b = max_val as u16 & 0x0FFF;
        let min_b = min_val as u16 & 0x0FFF;
        let sel = [
            0x00,
            0x03,
            (max_b >> 4) as u8,
            (((max_b & 0x0F) << 4) | ((min_b >> 8) & 0x0F)) as u8,
            min_b as u8,
        ];
        let bytes = wrap(0x10, &sel);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        match &d.body {
            ExtensionBody::VideoDepthRange(b) => {
                assert_eq!(b.ranges.len(), 1);
                match &b.ranges[0].body {
                    DepthRangeBody::ProductionDisparityHint { max, min } => {
                        assert_eq!(*max, -1);
                        assert_eq!(*min, 0);
                    }
                    _ => panic!("expected ProductionDisparityHint"),
                }
            }
            other => panic!("expected VideoDepthRange, got {other:?}"),
        }
        round_trip(&d);
    }

    #[test]
    fn parse_video_depth_range_multi_region_sei_round_trip() {
        // range_type 0x01 with empty body
        let sel = [0x01, 0x00, 0x01, 0x00];
        let bytes = wrap(0x10, &sel);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        match &d.body {
            ExtensionBody::VideoDepthRange(b) => {
                assert_eq!(b.ranges.len(), 2);
                assert!(matches!(b.ranges[0].body, DepthRangeBody::MultiRegionSei));
                assert!(matches!(b.ranges[1].body, DepthRangeBody::MultiRegionSei));
            }
            other => panic!("expected VideoDepthRange, got {other:?}"),
        }
        round_trip(&d);
    }

    /// r03-W9: a hint with range_length > 3 and a multi-region-SEI entry
    /// with a body used to be accepted with the tail dropped; they are now
    /// kept verbatim (`Other`) and round-trip byte-exact, never an error.
    #[test]
    fn parse_video_depth_range_preserves_oversize_range_bytes() {
        for sel in [
            &[0x00u8, 0x04, 0x06, 0x40, 0xFC, 0xEE][..],
            &[0x01, 0x02, 0xAA, 0xBB][..],
        ] {
            let bytes = wrap(0x10, sel);
            let d = ExtensionDescriptor::parse(&bytes).unwrap();
            match &d.body {
                ExtensionBody::VideoDepthRange(b) => {
                    assert!(matches!(b.ranges[0].body, DepthRangeBody::Other(_)));
                }
                other => panic!("expected VideoDepthRange, got {other:?}"),
            }
            round_trip(&d);
        }
    }

    /// A too-short hint (range_length < 3) remains an error: it cannot hold
    /// the two 12-bit values (pre-existing behaviour).
    #[test]
    fn parse_video_depth_range_rejects_short_hint() {
        let short = wrap(0x10, &[0x00, 0x02, 0x06, 0x40]);
        assert!(matches!(
            ExtensionDescriptor::parse(&short),
            Err(Error::InvalidDescriptor { .. })
        ));
    }

    #[test]
    fn parse_video_depth_range_empty_selector() {
        let bytes = wrap(0x10, &[]);
        let d = ExtensionDescriptor::parse(&bytes).unwrap();
        match &d.body {
            ExtensionBody::VideoDepthRange(b) => {
                assert!(b.ranges.is_empty());
            }
            other => panic!("expected VideoDepthRange, got {other:?}"),
        }
        round_trip(&d);
    }

    #[test]
    fn parse_video_depth_range_rejects_truncated() {
        // Only range_type byte, no range_length
        let sel = [0x00];
        let bytes = wrap(0x10, &sel);
        assert!(matches!(
            ExtensionDescriptor::parse(&bytes).unwrap_err(),
            crate::error::Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn parse_video_depth_range_rejects_overrun() {
        // range_length=5 but only 2 bytes follow
        let sel = [0x00, 0x05, 0xAA, 0xBB];
        let bytes = wrap(0x10, &sel);
        assert!(matches!(
            ExtensionDescriptor::parse(&bytes).unwrap_err(),
            crate::error::Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn range_type_full_range_round_trip() {
        for v in 0u8..=0xFF {
            let rt = RangeType::from_u8(v);
            assert_eq!(rt.to_u8(), v, "RangeType round-trip failed for 0x{v:02X}");
        }
    }

    #[test]
    fn range_type_known_values() {
        assert_eq!(RangeType::from_u8(0x00), RangeType::ProductionDisparityHint);
        assert_eq!(RangeType::from_u8(0x01), RangeType::MultiRegionSei);
        assert_eq!(RangeType::from_u8(0x02), RangeType::Reserved(0x02));
        assert_eq!(
            RangeType::ProductionDisparityHint.name(),
            "production disparity hint"
        );
        assert_eq!(RangeType::MultiRegionSei.name(), "multi-region SEI");
        assert_eq!(RangeType::Reserved(0xFF).name(), "reserved");
    }

    #[test]
    fn serialize_rejects_disparity_outside_12_bit_twos_complement() {
        // Pre-fix `*max as u16 & 0x0FFF` silently folded 2048 onto 0 (r03-W3).
        let d = VideoDepthRange {
            ranges: alloc::vec![DepthRange {
                range_type: RangeType::ProductionDisparityHint,
                body: DepthRangeBody::ProductionDisparityHint { max: 2048, min: 0 },
            }],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::ValueOutOfRange {
                field: "max_tcimsbf",
                ..
            }
        ));
        let d = VideoDepthRange {
            ranges: alloc::vec![DepthRange {
                range_type: RangeType::ProductionDisparityHint,
                body: DepthRangeBody::ProductionDisparityHint { max: 0, min: -2049 },
            }],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::ValueOutOfRange {
                field: "min_tcimsbf",
                ..
            }
        ));
    }
}
