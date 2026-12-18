//! Stuffing segment — ETSI EN 300 743 Table 7 (segment_type 0xFF).
//!
//! Stuffing bytes have no semantic meaning; their segment_type is 0xFF.
//! The body is opaque raw bytes.

use crate::error::{Error, Result};
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The stuffing segment_type.
pub const SEGMENT_TYPE: u8 = 0xFF;
/// Header: sync_byte(1) + segment_type(1) + page_id(2) + segment_length(2) = 6 bytes.
pub const HEADER_LEN: usize = 6;

/// A stuffing segment — opaque data bytes following the header.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StuffingSegment<'a> {
    /// The page_id from the segment header.
    pub page_id: u16,
    /// Opaque stuffing data bytes.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub data: &'a [u8],
}

impl StuffingSegment<'_> {
    /// Report EN 300 743 shall rules this segment breaks (none: stuffing
    /// has no rules beyond its framing, which parse checks).
    pub fn conformance(&self, _out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {}
}

impl<'a> Parse<'a> for StuffingSegment<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, HEADER_LEN, "stuffing_segment")?;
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
        need_in(bytes, total, "stuffing_segment data")?;
        Ok(StuffingSegment {
            page_id,
            data: &bytes[HEADER_LEN..total],
        })
    }
}

impl Serialize for StuffingSegment<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "StuffingSegment")?;
        buf[0] = crate::pes_data_field::SYNC_BYTE;
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(self.data.len())?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());
        buf[crate::segments::HEADER_LEN..len].copy_from_slice(self.data);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn round_trip() {
        let bytes = [0x0F, 0xFF, 0x00, 0x00, 0x00, 0x03, 0xAA, 0xBB, 0xCC];
        let seg = StuffingSegment::parse(&bytes).unwrap();
        assert_eq!(seg.data, &[0xAA, 0xBB, 0xCC]);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test: page_id changes output
        let mut seg2 = seg.clone();
        seg2.page_id = 9;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = StuffingSegment::parse(&out2).unwrap();
        assert_eq!(reparse.page_id, 9);
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [0x00, 0xFF, 0x00, 0x00, 0x00, 0x03, 0xAA, 0xBB, 0xCC];
        assert!(matches!(
            StuffingSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }
}
