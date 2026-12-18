//! End of Display Set Segment — ETSI EN 300 743 §7.2.6, Table 28 (segment_type 0x80).

use crate::error::{Error, Result};
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The end_of_display_set_segment segment_type.
pub const SEGMENT_TYPE: u8 = 0x80;
/// Header: sync_byte(1) + segment_type(1) + page_id(2) + segment_length(2) = 6 bytes. segment_length is 0 (Table 28).
pub const HEADER_LEN: usize = 6;

/// `what` of the rule that `segment_length` shall be zero (Table 28).
const EDS_LENGTH_RULE: &str = "end_of_display_set: segment_length shall be zero (Table 28)";

/// End of Display Set Segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EndOfDisplaySetSegment {
    /// The page_id (from generic segment header).
    pub page_id: u16,
    /// Bytes `segment_length` counts past the header, kept so the segment
    /// serializes back at its own length (Table 28: `segment_length` shall be
    /// zero).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub trailing: alloc::vec::Vec<u8>,
}

impl EndOfDisplaySetSegment {
    /// Report EN 300 743 shall rules this segment breaks, as
    /// [`broadcast_core::damage::Damage`] pushed to `out`.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        super::report_trailing(
            out,
            self.trailing.len(),
            broadcast_core::damage::Severity::Informational,
            EDS_LENGTH_RULE,
        );
    }
}

impl<'a> Parse<'a> for EndOfDisplaySetSegment {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, HEADER_LEN, "end_of_display_set_segment")?;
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
        need_in(
            bytes,
            HEADER_LEN + segment_length,
            "end_of_display_set_segment data",
        )?;
        Ok(EndOfDisplaySetSegment {
            page_id,
            trailing: bytes[HEADER_LEN..HEADER_LEN + segment_length].to_vec(),
        })
    }
}

impl Serialize for EndOfDisplaySetSegment {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "EndOfDisplaySetSegment")?;
        buf[0] = crate::pes_data_field::SYNC_BYTE;
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(self.trailing.len())?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());
        buf[HEADER_LEN..len].copy_from_slice(&self.trailing);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn serialize_into_short_output_is_output_buffer_too_small() {
        let bytes = [0x0F, 0x80, 0x00, 0x01, 0x00, 0x00];
        let seg = EndOfDisplaySetSegment::parse(&bytes).unwrap();
        let mut out = [0u8; 5];
        assert_eq!(
            seg.serialize_into(&mut out),
            Err(crate::Error::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(6, 5, "EndOfDisplaySetSegment")
            ))
        );
    }

    #[test]
    fn round_trip() {
        let bytes = [0x0F, 0x80, 0x00, 0x01, 0x00, 0x00];
        let seg = EndOfDisplaySetSegment::parse(&bytes).unwrap();
        assert_eq!(seg.page_id, 1);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test: mutation changes output
        let mut seg2 = seg.clone();
        seg2.page_id = 5;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = EndOfDisplaySetSegment::parse(&out2).unwrap();
        assert_eq!(reparse.page_id, 5);
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser
    /// (only by `PesDataField`, whose loop only ever calls a typed parser
    /// with `bytes[0] == 0x0F` anyway), so a direct caller of `Self::parse`
    /// could parse a non-segment, and re-serializing it would silently
    /// change byte 0 back to `0x0F`.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [0x00, 0x80, 0x00, 0x01, 0x00, 0x00];
        assert!(matches!(
            EndOfDisplaySetSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }
}
