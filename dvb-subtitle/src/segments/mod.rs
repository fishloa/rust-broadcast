//! Segment type modules.
//!
//! Each module implements one segment type from ETSI EN 300 743 §7.2,
//! plus an [`AnySegment`] dispatch enum and the [`SegmentDef`] trait.

pub mod alternative_clut;
pub mod clut_definition;
pub mod default_clut;
pub mod disparity_signalling;
pub mod display_definition;
pub mod end_of_display_set;
pub mod map_table;
pub mod object_data;
pub mod page_composition;
pub mod pixel_encode;
pub mod region_composition;
pub mod segment_type;
pub mod stuffing;

use crate::error::Error;
use broadcast_core::damage::{Damage, DamageKind, Severity};

/// Push one conformance finding: `what` is the fixed `"<segment>: <rule>"`
/// text of the rule (see each segment's `conformance`).
pub(crate) fn report(out: &mut alloc::vec::Vec<Damage>, severity: Severity, what: &'static str) {
    out.push(Damage::new(
        DamageKind::MetadataUninterpreted,
        severity,
        what,
    ));
}

/// Report non-empty `trailing` bytes kept verbatim after the last whole field
/// or entry (every segment; `rule` is the segment's fixed `what` text).
pub(crate) fn report_trailing(
    out: &mut alloc::vec::Vec<Damage>,
    trailing: usize,
    severity: Severity,
    what: &'static str,
) {
    if trailing != 0 {
        report(out, severity, what);
    }
}

/// Bytes of the generic subtitling_segment header (EN 300 743 §7.2.0, Table 6).
pub(crate) const HEADER_LEN: usize = 6;
/// Offset of `segment_type` within a segment header.
pub(crate) const SEGMENT_TYPE_OFFSET: usize = 1;
/// Offset of `page_id` within a segment header.
pub(crate) const PAGE_ID_OFFSET: usize = 2;
/// Bytes of `page_id`.
pub(crate) const PAGE_ID_LEN: usize = 2;
/// Offset of `segment_length` within a segment header.
pub(crate) const SEGMENT_LENGTH_OFFSET: usize = 4;
/// Bytes of `segment_length`.
pub(crate) const SEGMENT_LENGTH_LEN: usize = 2;

/// Range-check a segment body length against the generic segment header's
/// 16-bit `segment_length` field before it is narrowed and written, so a
/// body of 64 KiB or more is rejected instead of silently wrapped (see
/// `private/specs-verified/dvb/dvb-subtitle/`).
pub(crate) fn check_segment_length(len: usize) -> Result<u16, Error> {
    broadcast_core::len::fit_u16(len, "segment_length").map_err(|_| Error::SegmentTooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_len_is_rejected_not_wrapped() {
        // Before the fix, 65 536 silently wrapped to segment_length 0 and
        // returned Ok.
        assert_eq!(check_segment_length(65_536), Err(Error::SegmentTooLarge));
    }

    #[test]
    fn max_len_still_fits() {
        assert_eq!(check_segment_length(0xFFFF), Ok(0xFFFF));
    }
}
