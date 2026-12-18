//! Display Definition Segment — ETSI EN 300 743 §7.2.1, Table 8 (segment_type 0x14).
//!
//! Defines the display resolution and optional display window for a subtitle service.

use crate::error::{Error, Result};
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The display_definition_segment segment_type as listed in Table 7.
pub const SEGMENT_TYPE: u8 = 0x14;
/// Segment header is sync_byte(1) + segment_type(1) + page_id(2) + segment_length(2) = 6 bytes.
pub const HEADER_LEN: usize = 6;
/// Fixed segment body (after header): dds_version_number(4b)+display_window_flag(1b)+reserved(3b) + display_width(2) + display_height(2) = 5 bytes.
pub const FIXED_BODY_LEN: usize = 5;

/// Offset of the version/window-flag/reserved byte within the segment body.
const FLAGS_OFFSET: usize = 0;
/// Offset of `display_width` within the segment body.
const DISPLAY_WIDTH_OFFSET: usize = 1;
/// Offset of `display_height` within the segment body.
const DISPLAY_HEIGHT_OFFSET: usize = 3;
/// Shift placing `dds_version_number` at the top of the flags byte.
const DDS_VERSION_SHIFT: u32 = 4;
/// Mask of `dds_version_number`.
const DDS_VERSION_MASK: u8 = 0x0F;
/// Mask of the `display_window_flag`.
const DISPLAY_WINDOW_FLAG_MASK: u8 = 0x08;
/// Shift placing the `display_window_flag` below the version nibble.
const DISPLAY_WINDOW_FLAG_SHIFT: u32 = 3;
/// Mask of the reserved bits beside the window flag.
const RESERVED_MASK: u8 = 0x07;

/// Offsets of the four display-window position fields.
const WINDOW_HORIZONTAL_MIN_OFFSET: usize = 0;
const WINDOW_HORIZONTAL_MAX_OFFSET: usize = 2;
const WINDOW_VERTICAL_MIN_OFFSET: usize = 4;
const WINDOW_VERTICAL_MAX_OFFSET: usize = 6;
/// Bytes of a display-window position field.
const WINDOW_FIELD_LEN: usize = 2;
/// Optional display window fields: 4 × u16 = 8 bytes.
pub const WINDOW_LEN: usize = 8;

/// The display window of a [`DisplayDefinitionSegment`] (Table 8: present
/// iff `display_window_flag == 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisplayWindow {
    /// Left-most pixel of the display window.
    pub horizontal_position_minimum: u16,
    /// Right-most pixel of the display window.
    pub horizontal_position_maximum: u16,
    /// Upper-most line of the display window.
    pub vertical_position_minimum: u16,
    /// Bottom line of the display window.
    pub vertical_position_maximum: u16,
}

/// Display Definition Segment (DDS).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisplayDefinitionSegment {
    /// The page_id (from generic segment header).
    pub page_id: u16,
    /// Version of this DDS (modulo 16).
    pub dds_version_number: u8,
    /// Reserved bits in body byte 0 (bits `[2:0]`).
    pub reserved: u8,
    /// Maximum horizontal width in pixels minus 1 (0..4095).
    pub display_width: u16,
    /// Maximum vertical height in lines minus 1 (0..4095).
    pub display_height: u16,
    /// The display window: `Some` iff `display_window_flag` is 1 (Table 8).
    pub window: Option<DisplayWindow>,
    /// Bytes `segment_length` counts after the fields above, kept so the
    /// segment serializes back at its own length.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub trailing: alloc::vec::Vec<u8>,
}

/// `what` of the rule that `display_width` and `display_height` shall be in
/// `0..4095` (Table 8).
const DDS_DIMENSION_RULE: &str =
    "display_definition: display_width and display_height shall be in 0..4095 (Table 8)";
/// `what` of the rule that the window minimum shall not exceed its maximum
/// (Table 8: minimum is the left-most/upper-most, maximum the right-most/
/// bottom).
const DDS_WINDOW_ORDER_RULE: &str =
    "display_definition: display window minimum shall not exceed its maximum (Table 8)";
/// `what` of the rule that the window lies inside the display (Table 8:
/// "a window within the display resolution defined by display_width and
/// display_height").
const DDS_WINDOW_BOUNDS_RULE: &str =
    "display_definition: display window shall lie inside the display (Table 8)";
/// `what` of non-empty bytes kept past the fixed fields (Table 8).
const DDS_TRAILING_RULE: &str =
    "display_definition: extra bytes after the fixed fields, kept verbatim (Table 8)";
/// Largest `display_width` / `display_height` value (Table 8: `0..4095`).
const DISPLAY_DIMENSION_MAX: u16 = 4095;

impl DisplayDefinitionSegment {
    /// Report EN 300 743 shall rules this segment breaks, as
    /// [`broadcast_core::damage::Damage`] pushed to `out`.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        if self.display_width > DISPLAY_DIMENSION_MAX || self.display_height > DISPLAY_DIMENSION_MAX
        {
            super::report(out, Severity::Informational, DDS_DIMENSION_RULE);
        }
        if let Some(w) = self.window {
            if w.horizontal_position_minimum > w.horizontal_position_maximum
                || w.vertical_position_minimum > w.vertical_position_maximum
            {
                super::report(out, Severity::Informational, DDS_WINDOW_ORDER_RULE);
            } else if w.horizontal_position_maximum > self.display_width
                || w.vertical_position_maximum > self.display_height
            {
                super::report(out, Severity::Informational, DDS_WINDOW_BOUNDS_RULE);
            }
        }
        super::report_trailing(
            out,
            self.trailing.len(),
            Severity::Informational,
            DDS_TRAILING_RULE,
        );
    }
}

impl<'a> Parse<'a> for DisplayDefinitionSegment {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let min = HEADER_LEN + FIXED_BODY_LEN;
        need_in(bytes, min, "display_definition_segment")?;
        if bytes[0] != crate::pes_data_field::SYNC_BYTE {
            return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
                "sync_byte",
                u32::from(crate::pes_data_field::SYNC_BYTE),
                u32::from(bytes[0]),
            )));
        }
        if bytes[SEGMENT_TYPE_OFFSET] != SEGMENT_TYPE {
            return Err(Error::UnknownSegmentType(bytes[SEGMENT_TYPE_OFFSET]));
        }
        let page_id = Reader::at(bytes, PAGE_ID_OFFSET).u16("PAGE_ID")?;
        let segment_length =
            Reader::at(bytes, SEGMENT_LENGTH_OFFSET).u16("SEGMENT_LENGTH")? as usize;
        let total = HEADER_LEN + segment_length;
        need_in(bytes, total, "display_definition_segment data")?;
        let body = &bytes[HEADER_LEN..HEADER_LEN + segment_length];
        need_in(body, FIXED_BODY_LEN, "display_definition_segment body")?;
        let b0 = body[FLAGS_OFFSET];
        let dds_version_number = b0 >> DDS_VERSION_SHIFT;
        let display_window_flag = (b0 & DISPLAY_WINDOW_FLAG_MASK) != 0;
        let reserved = b0 & RESERVED_MASK;
        let display_width = Reader::at(body, DISPLAY_WIDTH_OFFSET).u16("DISPLAY_WIDTH")?;
        let display_height = Reader::at(body, DISPLAY_HEIGHT_OFFSET).u16("DISPLAY_HEIGHT")?;

        let fields_len = if display_window_flag {
            FIXED_BODY_LEN + WINDOW_LEN
        } else {
            FIXED_BODY_LEN
        };
        let trailing = body.iter().skip(fields_len).copied().collect();
        let window = if display_window_flag {
            need_in(
                body,
                FIXED_BODY_LEN + WINDOW_LEN,
                "display_definition_segment window",
            )?;
            let dw = &body[FIXED_BODY_LEN..FIXED_BODY_LEN + WINDOW_LEN];
            Some(DisplayWindow {
                horizontal_position_minimum: Reader::at(dw, WINDOW_HORIZONTAL_MIN_OFFSET)
                    .u16("WINDOW_HORIZONTAL_MIN")?,
                horizontal_position_maximum: Reader::at(dw, WINDOW_HORIZONTAL_MAX_OFFSET)
                    .u16("WINDOW_HORIZONTAL_MAX")?,
                vertical_position_minimum: Reader::at(dw, WINDOW_VERTICAL_MIN_OFFSET)
                    .u16("WINDOW_VERTICAL_MIN")?,
                vertical_position_maximum: Reader::at(dw, WINDOW_VERTICAL_MAX_OFFSET)
                    .u16("WINDOW_VERTICAL_MAX")?,
            })
        } else {
            None
        };
        Ok(DisplayDefinitionSegment {
            page_id,
            dds_version_number,
            reserved,
            display_width,
            display_height,
            window,
            trailing,
        })
    }
}

impl Serialize for DisplayDefinitionSegment {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + FIXED_BODY_LEN
            + if self.window.is_some() { WINDOW_LEN } else { 0 }
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "DisplayDefinitionSegment")?;
        // Generic header
        buf[0] = crate::pes_data_field::SYNC_BYTE; // sync_byte
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(len - HEADER_LEN)?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());

        // Fixed body byte 0: version(4b) | window_flag(1b) | reserved(3b)
        buf[HEADER_LEN + FLAGS_OFFSET] = (broadcast_core::len::fit_mask(
            self.dds_version_number,
            DDS_VERSION_MASK,
            "dds_version_number",
        )? << DDS_VERSION_SHIFT)
            | (u8::from(self.window.is_some()) << DISPLAY_WINDOW_FLAG_SHIFT)
            | broadcast_core::len::fit_mask(self.reserved, RESERVED_MASK, "reserved")?;
        // Fixed body bytes 1-4: display_width, display_height
        buf[HEADER_LEN + DISPLAY_WIDTH_OFFSET..HEADER_LEN + DISPLAY_HEIGHT_OFFSET]
            .copy_from_slice(&self.display_width.to_be_bytes());
        buf[HEADER_LEN + DISPLAY_HEIGHT_OFFSET..HEADER_LEN + FIXED_BODY_LEN]
            .copy_from_slice(&self.display_height.to_be_bytes());

        // Optional window
        if let Some(window) = self.window {
            let base = HEADER_LEN + FIXED_BODY_LEN;
            buf[base + WINDOW_HORIZONTAL_MIN_OFFSET..base + WINDOW_HORIZONTAL_MAX_OFFSET]
                .copy_from_slice(&window.horizontal_position_minimum.to_be_bytes());
            buf[base + WINDOW_HORIZONTAL_MAX_OFFSET..base + WINDOW_VERTICAL_MIN_OFFSET]
                .copy_from_slice(&window.horizontal_position_maximum.to_be_bytes());
            buf[base + WINDOW_VERTICAL_MIN_OFFSET..base + WINDOW_VERTICAL_MAX_OFFSET]
                .copy_from_slice(&window.vertical_position_minimum.to_be_bytes());
            buf[base + WINDOW_VERTICAL_MAX_OFFSET
                ..base + WINDOW_VERTICAL_MAX_OFFSET + WINDOW_FIELD_LEN]
                .copy_from_slice(&window.vertical_position_maximum.to_be_bytes());
        }
        let trailing_at = len - self.trailing.len();
        buf[trailing_at..len].copy_from_slice(&self.trailing);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn round_trip_no_window() {
        let bytes = [
            0x0F, 0x14, 0x00, 0x01, 0x00, 0x05, 0x30, 0x02, 0xCF, 0x01, 0x1F,
        ];
        let seg = DisplayDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.dds_version_number, 3);
        assert!(seg.window.is_none());
        assert_eq!(seg.display_width, 719);
        assert_eq!(seg.display_height, 287);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test: mutation changes output
        let mut seg2 = seg.clone();
        seg2.display_width = 100;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = DisplayDefinitionSegment::parse(&out2).unwrap();
        assert_eq!(reparse.display_width, 100);
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [
            0x00, 0x14, 0x00, 0x01, 0x00, 0x05, 0x30, 0x02, 0xCF, 0x01, 0x1F,
        ];
        assert!(matches!(
            DisplayDefinitionSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }

    #[test]
    fn round_trip_with_window() {
        let bytes = [
            0x0F, 0x14, 0x00, 0x01, 0x00, 0x0D, 0x48, 0x02, 0xCF, 0x01, 0x1F, 0x00, 0x32, 0x02,
            0x9E, 0x00, 0x14, 0x01, 0x0C,
        ];
        let seg = DisplayDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.dds_version_number, 4);
        let window = seg.window.expect("window present");
        assert_eq!(window.horizontal_position_minimum, 50);
        assert_eq!(window.horizontal_position_maximum, 670);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test: clearing the window clears the flag and drops it
        let mut seg2 = seg.clone();
        seg2.window = None;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2.len(), out.len());
        let reparse = DisplayDefinitionSegment::parse(&out2).unwrap();
        assert!(reparse.window.is_none());
    }

    /// R12-12: bytes the segment length counts beyond the fields are kept.
    #[test]
    fn bytes_after_the_fields_round_trip() {
        let bytes = [
            0x0F, 0x14, 0x00, 0x01, 0x00, 0x07, 0x30, 0x02, 0xCF, 0x01, 0x1F, 0xAA, 0xBB,
        ];
        let seg = DisplayDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.trailing, [0xAA, 0xBB]);
        assert_eq!(seg.try_to_bytes().unwrap(), bytes);
    }
}
