//! Disparity Signalling Segment — ETSI EN 300 743 §7.2.7, Table 29 (segment_type 0x15).
//!
//! Supports plano-stereoscopic 3DTV subtitling by allowing disparity values
//! to be ascribed to regions or subregions.

use crate::error::{Error, Result};
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};

/// Offsets of the three bytes of `interval_duration`.
const INTERVAL_DURATION_HIGH_OFFSET: usize = 1;
const INTERVAL_DURATION_MID_OFFSET: usize = 2;
const INTERVAL_DURATION_LOW_OFFSET: usize = 3;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The disparity_signalling_segment segment_type.
pub const SEGMENT_TYPE: u8 = 0x15;
/// Header: 6 bytes.
pub const HEADER_LEN: usize = 6;
/// Fixed body: dss_version_number(4b)+page_flag(1b)+reserved(3b) + page_default_disparity_shift(1) = 2 bytes.
pub const FIXED_LEN: usize = 2;

/// Bytes of the fixed update-sequence header (length + duration + count).
const UPDATE_SEQUENCE_HEADER_LEN: usize = 5;
/// Bytes of one interval entry.
const INTERVAL_LEN: usize = 2;
/// Bit width of `interval_duration`.
const INTERVAL_DURATION_BITS: u32 = 24;
/// Offset of `interval_duration` within the update sequence.
const INTERVAL_DURATION_OFFSET: usize = INTERVAL_DURATION_HIGH_OFFSET;
/// Offset of `division_period_count` within the update sequence.
const DIVISION_PERIOD_COUNT_OFFSET: usize = 4;
/// Offset of the first interval within the update sequence.
const INTERVALS_OFFSET: usize = UPDATE_SEQUENCE_HEADER_LEN;
/// Shifts placing each byte of `interval_duration`.
const INTERVAL_DURATION_SHIFT_HIGH: u32 = 16;
const INTERVAL_DURATION_SHIFT_MID: u32 = 8;

/// Bytes of a subregion entry without its optional position fields.
const SUBREGION_BASE_LEN: usize = 2;
/// Bytes of the subregion position fields (horizontal position + width).
const SUBREGION_POSITION_LEN: usize = 4;
/// Offsets within a subregion entry.
const SUBREGION_HORIZONTAL_OFFSET: usize = 0;
const SUBREGION_WIDTH_OFFSET: usize = 2;
/// Shift placing `subregion_disparity_shift_fractional` above the reserved
/// nibble.
const SUBREGION_FRACTIONAL_SHIFT: u32 = 4;
/// Mask of a nibble-sized subregion field.
const SUBREGION_NIBBLE_MASK: u8 = 0x0F;

/// Bytes of a region entry header.
const REGION_HEADER_LEN: usize = 2;
/// Largest `number_of_subregions_minus_1` a region can express (Table 29).
const MAX_SUBREGIONS: usize = 4;
/// Shift placing `update_sequence_region_flag`.
const REGION_FLAG_SHIFT: u32 = 7;
/// Mask of the region's reserved flag bits.
const REGION_RFU_MASK: u8 = 0x7C;
/// Mask of `number_of_subregions_minus_1`.
const SUBREGION_COUNT_MASK: u8 = 0x03;

/// Shift placing `dss_version_number` at the top of its byte.
const DSS_VERSION_SHIFT: u32 = 4;
/// Mask of `dss_version_number`.
const DSS_VERSION_MASK: u8 = 0x0F;
/// Mask of `update_sequence_page_flag`.
const UPDATE_SEQUENCE_PAGE_FLAG_MASK: u8 = 0x08;
/// Shift placing `update_sequence_page_flag`.
const UPDATE_SEQUENCE_PAGE_FLAG_SHIFT: u32 = 3;
/// Mask of the segment's reserved bits.
const DSS_RFU_MASK: u8 = 0x07;
/// Offset of `page_default_disparity_shift` within the segment body.
const PAGE_DEFAULT_SHIFT_OFFSET: usize = 1;
/// Mask of the region's `update_sequence_region_flag`.
const REGION_FLAG_MASK: u8 = 0x80;

/// A disparity shift update sequence as defined in Table 30.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisparityShiftUpdateSequence {
    /// Interval duration in 90kHz STC units (24-bit).
    pub interval_duration: u32,
    /// Interval count + disparity shift integer pairs. `division_period_count`
    /// (Table 30) is exactly this list's length — "the number of ... time
    /// intervals within the following ... 'for' loop" — so it is derived on
    /// serialize rather than stored (#1108/DS-W3: a stored count could
    /// diverge from the data it's supposed to describe).
    pub intervals: alloc::vec::Vec<DisparityShiftInterval>,
    /// Bytes `disparity_shift_update_sequence_length` counts beyond the
    /// intervals, kept so a sequence that carries them serializes back
    /// byte-for-byte.
    pub trailing: alloc::vec::Vec<u8>,
}

/// An interval within a disparity shift update sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisparityShiftInterval {
    /// Interval count multiplier.
    pub interval_count: u8,
    /// Disparity shift integer part (signed).
    pub disparity_shift_integer: i8,
}

impl DisparityShiftUpdateSequence {
    fn serialized_len(&self) -> usize {
        UPDATE_SEQUENCE_HEADER_LEN + self.intervals.len() * INTERVAL_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<()> {
        let body_len = self.serialized_len() - 1;
        buf[0] = broadcast_core::len::fit_u8(body_len, "disparity_shift_update_sequence_length")?;
        broadcast_core::len::fit_bits(
            u64::from(self.interval_duration),
            INTERVAL_DURATION_BITS,
            "interval_duration",
        )?;
        buf[INTERVAL_DURATION_OFFSET] =
            (self.interval_duration >> INTERVAL_DURATION_SHIFT_HIGH) as u8;
        buf[INTERVAL_DURATION_MID_OFFSET] =
            (self.interval_duration >> INTERVAL_DURATION_SHIFT_MID) as u8;
        buf[INTERVAL_DURATION_LOW_OFFSET] = self.interval_duration as u8;
        buf[DIVISION_PERIOD_COUNT_OFFSET] =
            broadcast_core::len::fit_u8(self.intervals.len(), "division_period_count")?;
        for (i, interval) in self.intervals.iter().enumerate() {
            let off = INTERVALS_OFFSET + i * INTERVAL_LEN;
            buf[off] = interval.interval_count;
            buf[off + 1] = interval.disparity_shift_integer as u8;
        }
        let trailing_at = INTERVALS_OFFSET + self.intervals.len() * INTERVAL_LEN;
        buf[trailing_at..trailing_at + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(())
    }

    fn parse(bytes: &[u8]) -> Result<(Self, usize)> {
        need_in(
            bytes,
            UPDATE_SEQUENCE_HEADER_LEN,
            "disparity_shift_update_sequence",
        )?;
        let seq_len = bytes[0] as usize;
        need_in(bytes, 1 + seq_len, "disparity_shift_update_sequence data")?;
        let dur = (u32::from(bytes[INTERVAL_DURATION_OFFSET]) << INTERVAL_DURATION_SHIFT_HIGH)
            | (u32::from(bytes[INTERVAL_DURATION_MID_OFFSET]) << INTERVAL_DURATION_SHIFT_MID)
            | u32::from(bytes[INTERVAL_DURATION_LOW_OFFSET]);
        let count = bytes[DIVISION_PERIOD_COUNT_OFFSET];
        let total = 1 + seq_len;
        let needed = INTERVALS_OFFSET + usize::from(count) * INTERVAL_LEN;
        if total < needed {
            let intervals_that_fit = total.saturating_sub(INTERVALS_OFFSET) / INTERVAL_LEN;
            let first_missing_ends = INTERVALS_OFFSET + (intervals_that_fit + 1) * INTERVAL_LEN;
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    needed.min(first_missing_ends),
                    total,
                    "disparity_shift_update_sequence interval",
                ),
            ));
        }
        let intervals = bytes[INTERVALS_OFFSET..needed]
            .chunks_exact(INTERVAL_LEN)
            .map(|pair| DisparityShiftInterval {
                interval_count: pair[0],
                disparity_shift_integer: pair[1] as i8,
            })
            .collect();
        Ok((
            DisparityShiftUpdateSequence {
                interval_duration: dur,
                intervals,
                trailing: bytes[needed..total].to_vec(),
            },
            total,
        ))
    }
}

/// The position of a subregion within its region, relative to the page:
/// present iff the region has more than one subregion (Table 29's
/// `number_of_subregions_minus_1 > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubregionPosition {
    /// Horizontal position relative to the page.
    pub horizontal_position: u16,
    /// Width in pixels.
    pub width: u16,
}

/// A subregion within a region for disparity signalling.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Subregion {
    /// Position, present iff the region has more than one subregion.
    pub position: Option<SubregionPosition>,
    /// Disparity shift integer part (signed).
    pub subregion_disparity_shift_integer: i8,
    /// Disparity shift fractional part (unsigned, in 1/16 pixel).
    pub subregion_disparity_shift_fractional: u8,
    /// Reserved bits in the subregion shift/frac byte (bits `[3:0]`).
    pub reserved: u8,
    /// Update sequence if flag is set.
    pub update_sequence: Option<DisparityShiftUpdateSequence>,
}

impl Subregion {
    fn serialized_len(&self) -> usize {
        let base = if self.position.is_some() {
            SUBREGION_POSITION_LEN + SUBREGION_BASE_LEN
        } else {
            SUBREGION_BASE_LEN
        };
        base + self
            .update_sequence
            .as_ref()
            .map_or(0, |u| u.serialized_len())
    }

    /// `has_pos` comes from the *region*, not this subregion (Table 29: the
    /// position fields are present for every subregion in a region, or none
    /// of them, per `number_of_subregions_minus_1`) — see DisparityRegion::
    /// serialize_into. Errors if this subregion's stored `Option` disagrees
    /// with that (#1108/DS-W3): writing this subregion's own state instead
    /// could silently misframe the following subregions/regions.
    fn serialize_into(&self, buf: &mut [u8], has_pos: bool) -> Result<()> {
        if self.position.is_some() != has_pos {
            return Err(Error::presence_mismatch("subregion position"));
        }
        let mut off = 0;
        if let Some(pos) = self.position {
            buf[SUBREGION_HORIZONTAL_OFFSET..SUBREGION_WIDTH_OFFSET]
                .copy_from_slice(&pos.horizontal_position.to_be_bytes());
            buf[SUBREGION_WIDTH_OFFSET..SUBREGION_POSITION_LEN]
                .copy_from_slice(&pos.width.to_be_bytes());
            off = SUBREGION_POSITION_LEN;
        }
        buf[off] = self.subregion_disparity_shift_integer as u8;
        buf[off + 1] = (broadcast_core::len::fit_mask(
            self.subregion_disparity_shift_fractional,
            SUBREGION_NIBBLE_MASK,
            "subregion_disparity_shift_fractional",
        )? << SUBREGION_FRACTIONAL_SHIFT)
            | broadcast_core::len::fit_mask(self.reserved, SUBREGION_NIBBLE_MASK, "reserved")?;
        off += SUBREGION_BASE_LEN;
        if let Some(ref seq) = self.update_sequence {
            seq.serialize_into(&mut buf[off..])?;
        }
        Ok(())
    }
}

/// A region entry in the disparity signalling segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisparityRegion {
    /// Region identifier.
    pub region_id: u8,
    /// Whether an update sequence follows for this region's subregions.
    pub update_sequence_region_flag: bool,
    /// Reserved bits in the region flags byte (bits `[6:2]`).
    pub reserved_flags: u8,
    /// Subregions within this region.
    pub subregions: alloc::vec::Vec<Subregion>,
}

impl DisparityRegion {
    fn serialized_len(&self) -> usize {
        REGION_HEADER_LEN
            + self
                .subregions
                .iter()
                .map(|s| s.serialized_len())
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<()> {
        let count = self.subregions.len();
        // number_of_subregions_minus_1 is 2 bits (Table 29): only 1..=4
        // subregions are representable. Pre-fix, `as u8` + `& 0x03` silently
        // wrapped an out-of-range count instead of rejecting it (#1108/DS-W3).
        if count == 0 || count > MAX_SUBREGIONS {
            return Err(Error::InvalidSubregionCount(count));
        }
        let num = (count - 1) as u8;
        buf[0] = self.region_id;
        buf[1] = (u8::from(self.update_sequence_region_flag) << REGION_FLAG_SHIFT)
            | broadcast_core::len::fit_mask(
                self.reserved_flags,
                REGION_RFU_MASK,
                "reserved_flags",
            )?
            | (num & SUBREGION_COUNT_MASK);
        // Position fields are present for every subregion, or none, per
        // whether the region itself has more than one (Table 29's
        // `if (number_of_subregions_minus_1 > 0)` guards the whole `for` body).
        let has_pos = count > 1;
        let mut off = REGION_HEADER_LEN;
        for sub in &self.subregions {
            sub.serialize_into(&mut buf[off..], has_pos)?;
            off += sub.serialized_len();
        }
        Ok(())
    }
}

/// Disparity Signalling Segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DisparitySignallingSegment {
    /// The page_id from the segment header.
    pub page_id: u16,
    /// DSS version number (modulo 16).
    pub dss_version_number: u8,
    /// Whether a page-level update sequence follows.
    pub update_sequence_page_flag: bool,
    /// Reserved bits in body byte 0 (bits `[2:0]`).
    pub reserved: u8,
    /// Default disparity shift for the whole page (signed).
    pub page_default_disparity_shift: i8,
    /// Page-level update sequence if flag is set.
    pub page_update_sequence: Option<DisparityShiftUpdateSequence>,
    /// Region entries.
    pub regions: alloc::vec::Vec<DisparityRegion>,
    /// Bytes past the last whole region (or subregion), kept verbatim so the
    /// segment serializes back at its own length (Table 29's region loop has
    /// no stuffing provision; a remainder is reported).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub trailing: alloc::vec::Vec<u8>,
}

/// `what` of the rule that `division_period_count` shall be at least 1
/// (Table 30).
const DSS_DIVISION_PERIOD_RULE: &str =
    "disparity_signalling: division_period_count shall be at least 1 (Table 30)";
/// `what` of the rule that `interval_count` shall be at least 1 (Table 30).
const DSS_INTERVAL_COUNT_RULE: &str =
    "disparity_signalling: interval_count shall be at least 1 (Table 30)";
/// `what` of the rule that `interval_duration` shall be at least 1 (Table 30:
/// "an exact multiple (>= 1) of frame periods"). Only the `>= 1` part is
/// checked: the frame rate is not carried in the subtitle stream.
const DSS_INTERVAL_DURATION_RULE: &str =
    "disparity_signalling: interval_duration shall be at least 1 (Table 30)";
/// `what` of non-empty bytes kept past the last whole region (Table 29).
const DSS_TRAILING_RULE: &str =
    "disparity_signalling: trailing partial region, kept verbatim (Table 29)";
/// Minimum `division_period_count` (Table 30: "number of unique disparity
/// values (>= 1)").
const MIN_DIVISION_PERIOD_COUNT: usize = 1;
/// Minimum `interval_count` (Table 30: "interval count >= 1").
const MIN_INTERVAL_COUNT: u8 = 1;
/// Minimum `interval_duration` (Table 30: "an exact multiple (>= 1) of frame
/// periods").
const MIN_INTERVAL_DURATION: u32 = 1;

impl DisparityShiftUpdateSequence {
    fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        if self.intervals.len() < MIN_DIVISION_PERIOD_COUNT {
            super::report(out, Severity::Informational, DSS_DIVISION_PERIOD_RULE);
        }
        if self
            .intervals
            .iter()
            .any(|i| i.interval_count < MIN_INTERVAL_COUNT)
        {
            super::report(out, Severity::Informational, DSS_INTERVAL_COUNT_RULE);
        }
        if self.interval_duration < MIN_INTERVAL_DURATION {
            super::report(out, Severity::Informational, DSS_INTERVAL_DURATION_RULE);
        }
    }
}

impl DisparitySignallingSegment {
    /// Report EN 300 743 shall rules this segment breaks, as
    /// `broadcast_core::damage::Damage` pushed to `out`: the update
    /// sequences' counts and duration limits (Table 30) and trailing bytes.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        if let Some(seq) = &self.page_update_sequence {
            seq.conformance(out);
        }
        for region in &self.regions {
            for sub in &region.subregions {
                if let Some(seq) = &sub.update_sequence {
                    seq.conformance(out);
                }
            }
        }
        super::report_trailing(
            out,
            self.trailing.len(),
            Severity::Degraded,
            DSS_TRAILING_RULE,
        );
    }
}

impl<'a> Parse<'a> for DisparitySignallingSegment {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            HEADER_LEN + FIXED_LEN,
            "disparity_signalling_segment",
        )?;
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
        need_in(bytes, total, "disparity_signalling_segment data")?;
        let body = &bytes[HEADER_LEN..HEADER_LEN + segment_length];
        need_in(body, FIXED_LEN, "disparity_signalling_segment body")?;
        let dss_version_number = body[0] >> DSS_VERSION_SHIFT;
        let update_sequence_page_flag = (body[0] & UPDATE_SEQUENCE_PAGE_FLAG_MASK) != 0;
        let reserved = body[0] & DSS_RFU_MASK;
        let page_default_disparity_shift = body[PAGE_DEFAULT_SHIFT_OFFSET] as i8;

        let mut pos = FIXED_LEN;
        let page_update_sequence = if update_sequence_page_flag {
            let (seq, seq_len) = DisparityShiftUpdateSequence::parse(&body[pos..])?;
            pos += seq_len;
            Some(seq)
        } else {
            None
        };

        let mut regions = alloc::vec::Vec::new();
        let mut trailing = alloc::vec::Vec::new();
        while pos < body.len() {
            if body.len() - pos < REGION_HEADER_LEN {
                trailing = body[pos..].to_vec();
                break;
            }
            let region_start = pos;
            let region_id = body[pos];
            pos += 1;
            let update_flag = (body[pos] & REGION_FLAG_MASK) != 0;
            let reserved_flags = body[pos] & REGION_RFU_MASK;
            let num_subregions_minus_1 = body[pos] & SUBREGION_COUNT_MASK;
            pos += 1;

            let mut subregions = alloc::vec::Vec::new();
            for _n in 0..=num_subregions_minus_1 {
                let has_pos = num_subregions_minus_1 > 0;
                let entry_len = if has_pos {
                    SUBREGION_POSITION_LEN + SUBREGION_BASE_LEN
                } else {
                    SUBREGION_BASE_LEN
                };
                if body.len() - pos < entry_len {
                    trailing = body[region_start..].to_vec();
                    break;
                }

                let position = if has_pos {
                    let horizontal_position = Reader::at(body, pos).u16("pos")?;
                    let width =
                        Reader::at(body, pos + SUBREGION_WIDTH_OFFSET).u16("SUBREGION_WIDTH")?;
                    pos += SUBREGION_POSITION_LEN;
                    Some(SubregionPosition {
                        horizontal_position,
                        width,
                    })
                } else {
                    None
                };

                let shift_int = body[pos] as i8;
                let shift_frac = body[pos + 1] >> SUBREGION_FRACTIONAL_SHIFT;
                let reserved = body[pos + 1] & SUBREGION_NIBBLE_MASK;
                pos += SUBREGION_BASE_LEN;

                let sub_update = if update_flag {
                    let (seq, seq_len) = DisparityShiftUpdateSequence::parse(&body[pos..])?;
                    pos += seq_len;
                    Some(seq)
                } else {
                    None
                };

                subregions.push(Subregion {
                    position,
                    subregion_disparity_shift_integer: shift_int,
                    subregion_disparity_shift_fractional: shift_frac,
                    reserved,
                    update_sequence: sub_update,
                });
            }

            let complete = subregions.len() == usize::from(num_subregions_minus_1) + 1;
            if !complete {
                break;
            }
            regions.push(DisparityRegion {
                region_id,
                update_sequence_region_flag: update_flag,
                reserved_flags,
                subregions,
            });
        }

        Ok(DisparitySignallingSegment {
            page_id,
            dss_version_number,
            update_sequence_page_flag,
            reserved,
            page_default_disparity_shift,
            page_update_sequence,
            regions,
            trailing,
        })
    }
}

impl Serialize for DisparitySignallingSegment {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + FIXED_LEN
            + self
                .page_update_sequence
                .as_ref()
                .map_or(0, |s| s.serialized_len())
            + self
                .regions
                .iter()
                .map(|r| r.serialized_len())
                .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "DisparitySignallingSegment")?;
        buf[0] = crate::pes_data_field::SYNC_BYTE;
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(len - HEADER_LEN)?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());

        buf[HEADER_LEN] = (broadcast_core::len::fit_mask(
            self.dss_version_number,
            DSS_VERSION_MASK,
            "dss_version_number",
        )? << DSS_VERSION_SHIFT)
            | (u8::from(self.update_sequence_page_flag) << UPDATE_SEQUENCE_PAGE_FLAG_SHIFT)
            | broadcast_core::len::fit_mask(self.reserved, DSS_RFU_MASK, "reserved")?;
        buf[HEADER_LEN + PAGE_DEFAULT_SHIFT_OFFSET] = self.page_default_disparity_shift as u8;

        let mut off = HEADER_LEN + FIXED_LEN;
        if let Some(ref seq) = self.page_update_sequence {
            seq.serialize_into(&mut buf[off..])?;
            off += seq.serialized_len();
        }
        for region in &self.regions {
            region.serialize_into(&mut buf[off..])?;
            off += region.serialized_len();
        }
        buf[off..off + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn round_trip_simple() {
        let bytes = [
            0x0F, 0x15, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        assert_eq!(seg.dss_version_number, 0);
        assert!(!seg.update_sequence_page_flag);
        assert_eq!(seg.regions.len(), 1);
        assert_eq!(seg.regions[0].region_id, 1);
        assert_eq!(seg.regions[0].subregions.len(), 1);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.regions[0].region_id = 5;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = DisparitySignallingSegment::parse(&out2).unwrap();
        assert_eq!(reparse.regions[0].region_id, 5);
    }

    /// #1129: `interval_duration` is 24 bits; a wider value must error.
    #[test]
    fn interval_duration_over_24_bits_is_rejected() {
        let mut seq = DisparityShiftUpdateSequence {
            interval_duration: 0x0100_0000,
            intervals: alloc::vec![],
            trailing: alloc::vec![],
        };
        let mut buf = [0u8; 16];
        assert!(matches!(
            seq.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
        seq.interval_duration = 0x00FF_FFFF;
        assert!(seq.serialize_into(&mut buf).is_ok());
        assert_eq!(&buf[1..4], &[0xFF, 0xFF, 0xFF]);
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [
            0x00, 0x15, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        assert!(matches!(
            DisparitySignallingSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }

    /// DS-W6 (#1108): Table 29's region loop has no stuffing provision, so a
    /// single leftover byte after the last complete region is now rejected,
    /// not silently dropped via a bare `break`.
    #[test]
    fn keeps_trailing_partial_region() {
        let bytes = [
            0x0F, 0x15, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xFF,
        ];
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        assert_eq!(seg.regions.len(), 1);
        assert_eq!(seg.trailing, [0xFF]);
        assert_eq!(seg.try_to_bytes().unwrap(), bytes);
        let mut out = alloc::vec::Vec::new();
        seg.conformance(&mut out);
        assert!(out.iter().any(|d| d.what() == DSS_TRAILING_RULE));
    }

    #[test]
    fn round_trip_with_page_update_seq() {
        let bytes = [
            0x0F, 0x15, 0x00, 0x01, 0x00, 0x0B, 0x88, 0x05, 0x08, 0x00, 0x00, 0x0A, 0x02, 0x01,
            0x10, 0x03, 0x20,
        ];
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        assert_eq!(seg.dss_version_number, 8);
        assert!(seg.update_sequence_page_flag);
        assert_eq!(seg.regions.len(), 0);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.page_default_disparity_shift = 10;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = DisparitySignallingSegment::parse(&out2).unwrap();
        assert_eq!(reparse.page_default_disparity_shift, 10);
    }

    #[test]
    fn round_trip_with_update_sequence() {
        let bytes = [
            0x0F, 0x15, 0x00, 0x01, 0x00, 0x16, 0x88, 0x05, 0x08, 0x00, 0x00, 0x0A, 0x02, 0x01,
            0x10, 0x03, 0x20, 0x01, 0x80, 0x10, 0x00, 0x06, 0x00, 0x00, 0x14, 0x01, 0x01, 0x08,
        ];
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        assert_eq!(seg.dss_version_number, 8);
        assert!(seg.update_sequence_page_flag);
        assert_eq!(seg.page_default_disparity_shift, 5);
        let seq = seg.page_update_sequence.as_ref().unwrap();
        assert_eq!(seq.intervals.len(), 2);
        assert_eq!(seg.regions.len(), 1);
        assert_eq!(seg.regions[0].region_id, 1);
        assert!(seg.regions[0].update_sequence_region_flag);
        assert_eq!(seg.regions[0].subregions.len(), 1);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.dss_version_number = 3;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = DisparitySignallingSegment::parse(&out2).unwrap();
        assert_eq!(reparse.dss_version_number, 3);
    }

    /// DS-W3 (#1108): `division_period_count` is now derived from
    /// `intervals.len()`, so appending an interval must grow the on-wire
    /// count byte and re-parse with the new interval intact.
    #[test]
    fn division_period_count_tracks_intervals_len() {
        let bytes = [
            0x0F, 0x15, 0x00, 0x01, 0x00, 0x0B, 0x88, 0x05, 0x08, 0x00, 0x00, 0x0A, 0x02, 0x01,
            0x10, 0x03, 0x20,
        ];
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        let mut seg2 = seg.clone();
        seg2.page_update_sequence
            .as_mut()
            .unwrap()
            .intervals
            .push(DisparityShiftInterval {
                interval_count: 5,
                disparity_shift_integer: -1,
            });
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        // division_period_count is body[4] of the update sequence, which
        // starts right after the 8-byte fixed header (offset HEADER_LEN+FIXED_LEN).
        let seq_off = HEADER_LEN + FIXED_LEN;
        assert_eq!(
            out2[seq_off + 4],
            3,
            "division_period_count must track intervals.len()"
        );
        let reparse = DisparitySignallingSegment::parse(&out2).unwrap();
        assert_eq!(reparse.page_update_sequence.unwrap().intervals.len(), 3);
    }

    /// DS-W3 (#1108): `number_of_subregions_minus_1` is 2 bits (Table 29), so
    /// 0 or more than 4 subregions must be rejected, not silently wrapped by
    /// `as u8 & 0x03`.
    #[test]
    fn rejects_out_of_range_subregion_count() {
        let region = DisparityRegion {
            region_id: 1,
            update_sequence_region_flag: false,
            reserved_flags: 0,
            subregions: alloc::vec::Vec::new(),
        };
        let mut buf = [0u8; 16];
        assert!(matches!(
            region.serialize_into(&mut buf),
            Err(Error::InvalidSubregionCount(0))
        ));

        let sub = Subregion {
            position: None,
            subregion_disparity_shift_integer: 0,
            subregion_disparity_shift_fractional: 0,
            reserved: 0,
            update_sequence: None,
        };
        let region5 = DisparityRegion {
            region_id: 1,
            update_sequence_region_flag: false,
            reserved_flags: 0,
            subregions: alloc::vec![sub; 5],
        };
        let mut buf = [0u8; 64];
        assert!(matches!(
            region5.serialize_into(&mut buf),
            Err(Error::InvalidSubregionCount(5))
        ));
    }

    /// DS-W3 (#1108): a region with 2+ subregions requires the position
    /// fields present on ALL of them (Table 29); one subregion disagreeing
    /// with the others must be rejected, not silently misframed.
    #[test]
    fn rejects_inconsistent_subregion_position() {
        let with_pos = Subregion {
            position: Some(SubregionPosition {
                horizontal_position: 10,
                width: 20,
            }),
            subregion_disparity_shift_integer: 0,
            subregion_disparity_shift_fractional: 0,
            reserved: 0,
            update_sequence: None,
        };
        let without_pos = Subregion {
            position: None,
            ..with_pos.clone()
        };
        let region = DisparityRegion {
            region_id: 1,
            update_sequence_region_flag: false,
            reserved_flags: 0,
            subregions: alloc::vec![with_pos, without_pos],
        };
        let mut buf = [0u8; 32];
        assert!(matches!(
            region.serialize_into(&mut buf),
            Err(Error::PresenceMismatch {
                what: "subregion position"
            })
        ));
    }

    fn update_sequence_with(seq: &[u8]) -> alloc::vec::Vec<u8> {
        let mut body = alloc::vec![0x08, 0x00];
        body.extend_from_slice(seq);
        let mut bytes = alloc::vec![0x0F, 0x15, 0x00, 0x01];
        bytes.extend_from_slice(&(body.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    /// R12-6 scenario A: a declared length too short for the fixed fields
    /// and the intervals it claims is refused, not read past.
    #[test]
    fn update_sequence_length_shorter_than_its_content_is_rejected() {
        let bytes = update_sequence_with(&[0x02, 0x00, 0x00, 0x00, 0x00]);
        assert!(DisparitySignallingSegment::parse(&bytes).is_err());
    }

    /// R12-6 scenario B: bytes the length counts beyond the intervals are
    /// kept, so the segment serializes back unchanged.
    #[test]
    fn update_sequence_trailing_bytes_round_trip() {
        let bytes = update_sequence_with(&[
            0x0A, 0x00, 0x00, 0x10, 0x01, 0x02, 0x03, 0xAA, 0xBB, 0xCC, 0xDD,
        ]);
        let seg = DisparitySignallingSegment::parse(&bytes).unwrap();
        let seq = seg.page_update_sequence.as_ref().unwrap();
        assert_eq!(seq.intervals.len(), 1);
        assert_eq!(seq.trailing, [0xAA, 0xBB, 0xCC, 0xDD]);
        assert_eq!(seg.try_to_bytes().unwrap(), bytes);
    }
}
