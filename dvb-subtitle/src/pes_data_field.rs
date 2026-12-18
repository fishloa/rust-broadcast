//! PES data field parsing — ETSI EN 300 743 §6.2, Table 3.
//!
//! The top-level structure that wraps the subtitling segments within a
//! DVB subtitle PES packet.

use crate::any::AnySegment;
use crate::error::{Error, Result};
use crate::segments::{HEADER_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_OFFSET};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The required `data_identifier` value for DVB subtitles.
pub const DATA_IDENTIFIER: u8 = 0x20;
/// The required `subtitle_stream_id` value.
pub const SUBTITLE_STREAM_ID: u8 = 0x00;
/// The sync_byte that prefixes every subtitling_segment.
pub const SYNC_BYTE: u8 = 0x0F;
/// The `end_of_PES_data_field_marker` value.
pub const END_OF_PES_MARKER: u8 = 0xFF;

/// The minimum PES data field: data_identifier(1) + subtitle_stream_id(1) + end_marker(1) = 3 bytes.
const MIN_FIELD_LEN: usize = 3;

/// Offset of `data_identifier` in the PES data field.
const DATA_IDENTIFIER_OFFSET: usize = 0;
/// Offset of `subtitle_stream_id` in the PES data field.
const SUBTITLE_STREAM_ID_OFFSET: usize = 1;
/// Bytes before the first segment: `data_identifier` + `subtitle_stream_id`.
const PES_HEADER_LEN: usize = 2;

/// The top-level PES data field structure for DVB subtitles.
///
/// Contains the data_identifier, subtitle_stream_id, one or more
/// subtitling segments, and the end-of-PES marker.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PesDataField<'a> {
    /// The subtitle_stream_id (must be 0x00).
    pub subtitle_stream_id: u8,
    /// The parsed subtitling segments.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub segments: alloc::vec::Vec<AnySegment<'a>>,
    /// The byte after the last whole segment: `None` when there is none, or
    /// when the last segment is truncated (its `segment_length` runs past the
    /// field, so the byte where a marker would be is the truncated segment's
    /// own bytes); otherwise the byte verbatim (Table 3: `0xFF`).
    pub end_of_pes_data_field_marker: Option<u8>,
    /// Raw bytes after the last whole segment, from the truncated segment's
    /// sync byte when one is present, else after the marker (or the whole
    /// rest when the marker is absent), kept for byte-exact round-trip.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) suffix: &'a [u8],
    /// Whether the segment loop stopped because the next segment's
    /// `segment_length` runs past the end of the field (or its header is
    /// cut short); its bytes are in `suffix`.
    pub truncated_segment: bool,
}

/// `what` of the rule that `subtitle_stream_id` shall be `0x00` (Table 3).
const STREAM_ID_RULE: &str = "pes_data_field: subtitle_stream_id shall be 0x00 (Table 3)";
/// `what` of the rule that the end marker shall be present and `0xFF` (Table 3).
const END_MARKER_RULE: &str =
    "pes_data_field: end_of_PES_data_field_marker shall be 0xFF (Table 3)";
/// `what` of a segment whose `segment_length` runs past the end of the field
/// (Table 3).
const TRUNCATED_SEGMENT_RULE: &str =
    "pes_data_field: segment_length runs past the end of the field (Table 3)";
/// `what` of the rule that each PCS region address lies inside the display
/// (§5.1.3, §7.2.2: the display is the DDS's `display_width x display_height`
/// plus one, or 720x576 without a DDS).
const REGION_ADDRESS_RULE: &str =
    "page_composition: region address shall lie inside the display (§7.2.2, Table 9)";
/// Screen resolution assumed when a display set has no DDS (§5.1.3: "the
/// decoder shall assume a screen resolution of 720 by 576 pixels").
const NO_DDS_DISPLAY_WIDTH: u16 = 720;
const NO_DDS_DISPLAY_HEIGHT: u16 = 576;

impl<'a> Parse<'a> for PesDataField<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, MIN_FIELD_LEN, "PES_data_field")?;
        if bytes[DATA_IDENTIFIER_OFFSET] != DATA_IDENTIFIER {
            return Err(Error::BadDataIdentifier(bytes[DATA_IDENTIFIER_OFFSET]));
        }
        let subtitle_stream_id = bytes[SUBTITLE_STREAM_ID_OFFSET];
        if subtitle_stream_id != SUBTITLE_STREAM_ID {
            // Per spec it must be 0x00 but we parse it anyway
        }

        let mut pos: usize = PES_HEADER_LEN;
        let mut segments = alloc::vec::Vec::new();
        let mut truncated_segment = false;

        // Read segments: each starts with sync_byte 0x0F
        while pos < bytes.len() && bytes[pos] == SYNC_BYTE {
            if pos + HEADER_LEN > bytes.len() {
                // A sync byte with a cut-short segment header: a truncated
                // segment, kept verbatim in `suffix`.
                truncated_segment = true;
                break;
            }
            let segment_length =
                Reader::at(bytes, pos + SEGMENT_LENGTH_OFFSET).u16("SEGMENT_LENGTH")? as usize;
            let segment_end = pos + HEADER_LEN + segment_length;
            if segment_end > bytes.len() {
                // Segment data exceeds available bytes (truncated PES): stop
                // and keep everything from the sync byte on in `suffix`.
                truncated_segment = true;
                break;
            }

            let seg_bytes = &bytes[pos..segment_end];
            let segment_type = crate::segments::segment_type::SegmentType::from_u8(
                bytes[pos + SUBTITLE_STREAM_ID_OFFSET],
            );

            match AnySegment::dispatch(segment_type, seg_bytes) {
                Some(Ok(seg)) => segments.push(seg),
                Some(Err(e)) => {
                    // A recognised segment_type whose typed parse rejected the
                    // body. Kept distinct from `Unknown` (DS-W1/#1108): folding
                    // this into `Unknown` let a broken typed parser hide behind
                    // the same byte-exact raw-passthrough round-trip as a
                    // genuinely unimplemented segment_type, so the real-fixture
                    // gate couldn't fail even if every typed parse of this
                    // segment_type was broken.
                    segments.push(AnySegment::Malformed {
                        segment_type: segment_type.to_u8(),
                        page_id: Reader::at(seg_bytes, PAGE_ID_OFFSET).u16("PAGE_ID")?,
                        data: &seg_bytes[HEADER_LEN..],
                        err: e,
                    });
                }
                None => {
                    // Unknown segment_type: preserve as raw
                    segments.push(AnySegment::Unknown {
                        segment_type: segment_type.to_u8(),
                        page_id: Reader::at(seg_bytes, PAGE_ID_OFFSET).u16("PAGE_ID")?,
                        data: &seg_bytes[HEADER_LEN..],
                    });
                }
            }

            pos = segment_end;
        }

        let rest = &bytes[pos..];
        let (end_of_pes_data_field_marker, suffix) = if truncated_segment {
            (None, rest)
        } else {
            match rest.split_first() {
                Some((&marker, suffix)) => (Some(marker), suffix),
                None => (None, rest),
            }
        };

        Ok(PesDataField {
            subtitle_stream_id,
            segments,
            end_of_pes_data_field_marker,
            suffix,
            truncated_segment,
        })
    }
}

impl Serialize for PesDataField<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        PES_HEADER_LEN
            + self.suffix.len()
            + usize::from(self.end_of_pes_data_field_marker.is_some())
            + self
                .segments
                .iter()
                .map(|s| s.serialized_len())
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "PesDataField")?;
        buf[DATA_IDENTIFIER_OFFSET] = DATA_IDENTIFIER;
        buf[SUBTITLE_STREAM_ID_OFFSET] = self.subtitle_stream_id;
        let mut off = PES_HEADER_LEN;
        for seg in &self.segments {
            let seg_len = seg.serialized_len();
            seg.serialize_into(&mut buf[off..off + seg_len])?;
            off += seg_len;
        }
        if let Some(marker) = self.end_of_pes_data_field_marker {
            buf[off] = marker;
            off += 1;
        }
        buf[off..off + self.suffix.len()].copy_from_slice(self.suffix);
        Ok(len)
    }
}

impl PesDataField<'_> {
    /// Report EN 300 743 shall rules this field breaks, as
    /// [`broadcast_core::damage::Damage`] pushed to `out`: `subtitle_stream_id`
    /// shall be `0x00` and the end marker shall be present and `0xFF` (Table
    /// 3), plus each segment's own findings.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        if self.subtitle_stream_id != SUBTITLE_STREAM_ID {
            crate::segments::report(out, Severity::Informational, STREAM_ID_RULE);
        }
        if self.truncated_segment {
            crate::segments::report(out, Severity::Degraded, TRUNCATED_SEGMENT_RULE);
        } else if self.end_of_pes_data_field_marker != Some(END_OF_PES_MARKER) {
            crate::segments::report(out, Severity::Informational, END_MARKER_RULE);
        }
        // The display the PCS region addresses are relative to: the DDS in
        // this data field when there is one (`display_width`/`display_height`
        // are the maximum coordinate, i.e. size minus one, Table 8), else the
        // 720x576 screen of a display set without a DDS (§5.1.3).
        let (display_width, display_height) = self
            .segments
            .iter()
            .find_map(|seg| match seg {
                AnySegment::DisplayDefinition(dds) => Some((dds.display_width, dds.display_height)),
                _ => None,
            })
            .unwrap_or((NO_DDS_DISPLAY_WIDTH - 1, NO_DDS_DISPLAY_HEIGHT - 1));
        for seg in &self.segments {
            seg.conformance(out);
            if let AnySegment::PageComposition(pcs) = seg
                && pcs.regions.iter().any(|r| {
                    r.region_horizontal_address > display_width
                        || r.region_vertical_address > display_height
                })
            {
                crate::segments::report(out, Severity::Degraded, REGION_ADDRESS_RULE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Serialize;

    #[test]
    fn round_trip_single_end_of_display_set() {
        let bytes = [
            0x20, 0x00, // data_identifier + subtitle_stream_id
            0x0F, 0x80, 0x00, 0x01, 0x00, 0x00, // end of display set
            0xFF, // end marker
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.segments.len(), 1);
        let out = field.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn round_trip_multiple_segments() {
        let bytes = [
            0x20, 0x00, // Display definition
            0x0F, 0x14, 0x00, 0x01, 0x00, 0x05, 0x30, 0x02, 0xCF, 0x01, 0x1F,
            // Page composition: 1 region = 2 fixed + 6 = 8 body → seg_len=0x08
            0x0F, 0x10, 0x00, 0x01, 0x00, 0x08, 0x0A, 0x08, 0x01, 0x00, 0x00, 0x64, 0x00, 0x32,
            // End of display set
            0x0F, 0x80, 0x00, 0x01, 0x00, 0x00, 0xFF,
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.segments.len(), 3);
        assert_eq!(field.segments[0].name(), "DISPLAY_DEFINITION");
        assert_eq!(field.segments[1].name(), "PAGE_COMPOSITION");
        assert_eq!(field.segments[2].name(), "END_OF_DISPLAY_SET");
        let out = field.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn unknown_segment_preserved() {
        let bytes = [
            0x20, 0x00, 0x0F, 0xA0, 0x00, 0x01, 0x00, 0x02, 0xCA, 0xFE, // unknown 0xA0
            0xFF,
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.segments.len(), 1);
        assert_eq!(field.segments[0].name(), "UNKNOWN");
        let out = field.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn malformed_typed_segment_distinct_from_unknown() {
        // segment_type 0x13 (OBJECT_DATA) is a recognised type, but a
        // well-framed body shorter than its fixed fields (Table 17) is a
        // typed parse failure, not an unrecognised segment_type. DS-W1
        // (#1108): it must be `Malformed`, distinct from `Unknown`.
        let bytes = [
            0x20, 0x00, // data_identifier + subtitle_stream_id
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x01, 0xCA, // object_data, len=1 (too short)
            0xFF,
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.segments.len(), 1);
        assert_eq!(field.segments[0].name(), "MALFORMED");
        assert!(!matches!(field.segments[0], AnySegment::Unknown { .. }));
        assert!(matches!(
            field.segments[0],
            AnySegment::Malformed {
                segment_type: 0x13,
                ..
            }
        ));
        // Still round-trips byte-exact, same as Unknown.
        let out = field.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn bad_data_identifier() {
        let bytes = [0x00, 0x00, 0xFF];
        let err = PesDataField::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::BadDataIdentifier(0x00)));
    }

    #[test]
    fn wrong_end_marker_after_the_last_segment_is_kept_verbatim() {
        let bytes = [
            0x20, 0x00, // data_identifier + subtitle_stream_id
            0x0F, 0x80, 0x00, 0x01, 0x00, 0x00, // end of display set
            0xFE, // end_of_PES_data_field_marker must be 0xFF
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.end_of_pes_data_field_marker, Some(0xFE));
        assert!(field.suffix.is_empty());
        assert_eq!(field.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn absent_end_marker_is_kept_verbatim() {
        let bytes = [0x20, 0x00, 0x0F, 0x80, 0x00, 0x01, 0x00, 0x00];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.end_of_pes_data_field_marker, None);
        assert_eq!(field.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn truncated_segment_still_parses_with_the_remainder_kept() {
        let bytes = [
            0x20, 0x00, //
            0x0F, 0x10, 0x00, 0x01, 0x00, 0x20, 0x01, // segment_length 0x20, 1 byte present
        ];
        let field = PesDataField::parse(&bytes).unwrap();
        assert_eq!(field.segments.len(), 0);
        assert!(field.truncated_segment);
        // The byte where a marker would be is the truncated segment's own
        // body, not a marker.
        assert_eq!(field.end_of_pes_data_field_marker, None);
        assert_eq!(field.suffix, &bytes[2..]);
        assert_eq!(field.try_to_bytes().unwrap(), bytes);
        let mut out = alloc::vec::Vec::new();
        field.conformance(&mut out);
        let whats: alloc::vec::Vec<_> = out.iter().map(|d| d.what()).collect();
        assert_eq!(whats, alloc::vec![TRUNCATED_SEGMENT_RULE]);
    }
}
