use super::*;

pub(super) fn carried_top_level(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    fourcc != b"mfra" && fourcc != b"styp" && fourcc != b"emsg"
}

/// Whether a top-level box is read for its typed form even when nothing is
/// carried for a rewrite.
pub(super) fn typed_top_level(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    fourcc == b"etyp"
        || fourcc == b"otyp"
        || *fourcc == crate::atsc_event::EVTI
        || *fourcc == crate::watermark::WMPI
        || *fourcc == crate::adobe::ABST
        || *fourcc == crate::adobe::AFRA
}

/// Whether an opaque `stsd` holds an entry with a body, which means a known
/// four-CC failed to parse. A header-only entry is a caller's raw sample entry
/// and stays legal in both modes.
pub(super) fn opaque_stsd_has_body(stsd: &[u8]) -> bool {
    let Some(body) = stsd.get(BOX_HEADER_MIN_SIZE..) else {
        return false;
    };
    if body.len() < FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() {
        return false;
    }
    let Ok(count) =
        broadcast_core::wire::Reader::at(body, FULLBOX_EXTRA_SIZE).u32("stsd entry count")
    else {
        return false;
    };
    let mut at = FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();
    for _ in 0..count {
        let Some(entry) = body.get(at..) else {
            return false;
        };
        let Ok(header) = BoxHeader::parse(entry) else {
            return false;
        };
        let header_size = u64::try_from(header.header_size()).unwrap_or(u64::MAX);
        if header.size == 0 {
            return entry.len() as u64 > header_size;
        }
        if header.size > header_size {
            return true;
        }
        if header.size < header_size {
            return false;
        }
        at = at.saturating_add(header.header_size());
    }
    false
}

/// Convert a byte-slice length to the wire's 64-bit offset domain.
pub(super) fn len_u64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// The damage report's resolved range for one reader range.
pub(super) fn to_core_range(range: ByteRange) -> broadcast_core::range::ByteRange {
    broadcast_core::range::ByteRange::new(range.offset(), range.len())
}

/// The `trun` samples one parsed `moof` holds.
pub(super) fn decoded_samples(moof: &MovieFragmentBox) -> u64 {
    moof.traf
        .iter()
        .flat_map(|traf| &traf.trun)
        .fold(0u64, |total, run| {
            total.saturating_add(run.samples.len() as u64)
        })
}

/// Whether a fragment parse failure is one the permissive mode tolerates.
///
/// A `LimitExceeded` is never tolerated: the caps bind both modes.
pub(super) fn tolerable_fragment_error(error: &Error) -> bool {
    matches!(
        error,
        Error::BufferTooShort(_)
            | Error::InvalidInput(_)
            | Error::UnsupportedFeature(_)
            | Error::SampleDataBudgetExceeded { .. }
            | Error::ZeroWidthTrunBudgetExceeded { .. }
    )
}

/// Two neighbouring `tfra` entries: the pair that shares a `moof_offset` when
/// the table lists every sync sample of a fragment.
pub(super) const ADJACENT_ENTRIES: usize = 2;

/// The decode time at which a track's `stts` ends: where a following fragment
/// without `tfdt` continues the timeline (§8.8.12).
pub(super) fn table_decode_end(stbl: &crate::init_segment::SampleTableBox) -> u64 {
    stbl.children
        .iter()
        .find_map(|child| match child {
            StblChild::Stts(stts) => Some(stts),
            _ => None,
        })
        .map_or(0, |stts| {
            stts.entries.iter().fold(0u64, |end, entry| {
                end.saturating_add(u64::from(entry.sample_count) * u64::from(entry.sample_delta))
            })
        })
}

/// Where `time`, in the index's own timescale, falls among a `sidx`'s
/// references (§8.14.3).
///
/// Reference offsets start at the box's `first_offset` past the byte following
/// the `sidx`, and each later reference follows the previous one's
/// `referenced_size`; each covers `subsegment_duration` from the end of the
/// one before, the first from `earliest_presentation_time`.
pub(super) fn locate_in_index(index: &SegmentIndex, time: u64) -> Result<Located> {
    let mut start = index.index.earliest_presentation_time;
    let Some(mut offset) = index.anchor.checked_add(index.index.first_offset) else {
        return Ok(Located::Empty);
    };
    let mut last = None;
    for (position, reference) in index.index.references.iter().enumerate() {
        let entry = IndexEntry {
            offset,
            nested: reference.reference_type != 0,
        };
        if position == 0 && time < start {
            return Ok(Located::Before(entry));
        }
        let Some(end) = start.checked_add(u64::from(reference.subsegment_duration)) else {
            return Err(Error::ArithmeticOverflow {
                what: WHAT_INDEX_END_OVERFLOW,
            });
        };
        if time < end {
            return Ok(Located::Covers(entry));
        }
        last = Some(entry);
        start = end;
        let Some(next) = offset.checked_add(u64::from(reference.referenced_size)) else {
            break;
        };
        offset = next;
    }
    Ok(last.map_or(Located::Empty, Located::After))
}

/// The offset one past the last byte a `sidx` references.
pub(super) fn span_end(index: &SegmentIndex) -> Option<u64> {
    index.index.references.iter().try_fold(
        index.anchor.checked_add(index.index.first_offset)?,
        |at, r| at.checked_add(u64::from(r.referenced_size)),
    )
}

/// The last reference of a `sidx`.
pub(super) fn last_entry(index: &SegmentIndex) -> Option<IndexEntry> {
    let last = index.index.references.last()?;
    let before: u64 = index
        .index
        .references
        .iter()
        .take(index.index.references.len().saturating_sub(1))
        .map(|reference| u64::from(reference.referenced_size))
        .sum();
    Some(IndexEntry {
        offset: index
            .anchor
            .checked_add(index.index.first_offset)?
            .checked_add(before)?,
        nested: last.reference_type != 0,
    })
}

/// The `moof` a `tfra` names for `decode_time`: the last listed sync sample at
/// or before it, or the first when the time precedes every entry (§8.8.10).
pub(super) fn moof_in_tfra(
    tfra: &crate::timing::TrackFragmentRandomAccessBox,
    decode_time: u64,
) -> Option<u64> {
    let mut chosen = None;
    for entry in &tfra.entries {
        if entry.time <= decode_time {
            chosen = Some(entry.moof_offset);
        } else {
            break;
        }
    }
    chosen.or_else(|| tfra.entries.first().map(|entry| entry.moof_offset))
}
