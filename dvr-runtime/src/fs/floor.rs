//! The sequence floor of an archive whose newest period has a damaged index.
//!
//! A restarted route numbers above [`FsArchive::seq_floor`]. When the newest
//! period's playlist is rejected (a corrupt line, a bad marker, a record after
//! the end list) its records are unreadable, but what they claimed is still
//! partly knowable: the longest record-aligned prefix that parses gives the
//! period's first sequence number and the records before the damage, and the
//! media file bounds what followed. The floor is rebuilt from those two and is
//! never lower than the true last sequence; where that cannot be shown the
//! original error stands.
//!
//! The damaged index is left exactly as it is. Nothing written here, so the
//! evidence stays for whoever repairs it, and the new run opens a new period
//! above the floor, which makes the damaged one an older period that is never
//! consulted again.

use std::fs;

use broadcast_core::range::ByteRange;
use media_plane::ids::SegmentSeq;

use super::{FsArchive, read_bounded_playlist};
use crate::layout;
use crate::read::{PlaylistError, ReadError, parse_period_playlist};
use crate::recover::RecoveredBox;
use crate::{ArchiveContainer, PeriodNum};
use mpeg_ts::ts::TS_PACKET_SIZE;

/// What the floor was bounded by when the playlist could not be read in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FloorBasis {
    /// An fMP4 period: the fragments its media file holds, counted from box
    /// headers alone ([`FloorRepair::counted`] is that count).
    FragmentCount,
    /// A TS period: a segment boundary cannot be recovered from the media, so
    /// every whole or partial 188-byte packet after the last record that
    /// parsed counts as one segment, the most a segment can be at least one
    /// packet ([`FloorRepair::counted`] is the byte count). The floor is then
    /// an upper bound, which is safe: a floor too high only skips numbers.
    UnindexedBytes,
}

impl FloorBasis {
    /// The basis' label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::FragmentCount => "fragment-count",
            Self::UnindexedBytes => "unindexed-bytes",
        }
    }
}

broadcast_core::impl_spec_display!(FloorBasis);

/// A floor that was rebuilt because the newest period's playlist is damaged.
#[derive(Debug)]
#[non_exhaustive]
pub struct FloorRepair {
    /// The period whose playlist is damaged. It is left untouched.
    pub period: PeriodNum,
    /// The floor that was rebuilt for it.
    pub floor: SegmentSeq,
    /// Why the playlist was rejected.
    pub cause: PlaylistError,
    /// What bounded the floor beyond the readable records.
    pub basis: FloorBasis,
    /// The count `basis` names.
    pub counted: u64,
    /// Records that parsed before the damage.
    pub kept_records: usize,
}

/// The highest archived sequence number, and how it was established.
#[derive(Debug)]
#[non_exhaustive]
pub struct SeqFloor {
    /// The floor, or `None` for an archive that holds no segment.
    pub floor: Option<SegmentSeq>,
    /// Set when the newest period's playlist was damaged and the floor was
    /// rebuilt from what survives.
    pub repair: Option<FloorRepair>,
}

impl SeqFloor {
    pub(super) const fn read(floor: Option<SegmentSeq>) -> Self {
        Self {
            floor,
            repair: None,
        }
    }
}

impl FsArchive {
    pub(super) fn repaired_floor(
        &self,
        period: PeriodNum,
        cause: PlaylistError,
    ) -> Result<SeqFloor, ReadError> {
        let path = self.dir.join(layout::playlist_file_name(period));
        let Ok(data) = read_bounded_playlist(&path, &self.limits.playlist) else {
            return Err(cause.into());
        };
        let Some(prefix) = self.longest_valid_prefix(period, &data) else {
            return Err(cause.into());
        };
        let media = self
            .dir
            .join(layout::media_file_name(period, self.container));
        let media_len = match fs::metadata(&media) {
            Ok(metadata) => metadata.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(cause.into()),
            Err(e) => return Err(ReadError::Io { kind: e.kind() }),
        };
        let Ok(records) = u64::try_from(prefix.records) else {
            return Err(cause.into());
        };
        let (extra, basis, counted) = match self.container {
            ArchiveContainer::Fmp4 => {
                let spans = match self.recover_spans(period, self.limits.playlist.max_segments) {
                    Ok(spans) => spans,
                    Err(error @ ReadError::Io { .. }) => return Err(error),
                    Err(_) => return Err(cause.into()),
                };
                let Ok(fragments) = u64::try_from(
                    spans
                        .iter()
                        .filter(|b| matches!(b, RecoveredBox::Fragment(_)))
                        .count(),
                ) else {
                    return Err(cause.into());
                };
                (fragments.max(records), FloorBasis::FragmentCount, fragments)
            }
            ArchiveContainer::Ts => {
                let unindexed = media_len.saturating_sub(prefix.indexed_end);
                (
                    records.saturating_add(unindexed.div_ceil(TS_PACKET_SIZE as u64)),
                    FloorBasis::UnindexedBytes,
                    unindexed,
                )
            }
        };
        let last = u64::from(prefix.first)
            .checked_add(extra)
            .and_then(|total| total.checked_sub(1))
            .and_then(|last| u32::try_from(last).ok())
            .map(SegmentSeq::new);
        let Some(floor) = last else {
            return Err(ReadError::FloorBeyondSequenceSpace {
                period,
                counted,
                cause: Box::new(cause),
            });
        };
        Ok(SeqFloor {
            floor: Some(floor),
            repair: Some(FloorRepair {
                period,
                floor,
                cause,
                basis,
                counted,
                kept_records: prefix.records,
            }),
        })
    }

    fn longest_valid_prefix(&self, period: PeriodNum, data: &[u8]) -> Option<ValidPrefix> {
        let uri = layout::media_file_name(period, self.container);
        let mut cuts = Vec::new();
        let mut line_start = 0usize;
        for (i, byte) in data.iter().enumerate() {
            if *byte == b'\n' {
                if data.get(line_start..i) == Some(uri.as_bytes()) {
                    cuts.push(i + 1);
                }
                line_start = i + 1;
            }
        }
        let parse = |cut: usize| {
            parse_period_playlist(
                period,
                self.container,
                data.get(..cut)?,
                &self.limits.playlist,
            )
            .ok()
        };
        let (mut lo, mut hi) = (0usize, cuts.len());
        let mut best = None;
        while lo < hi {
            let mid = lo.midpoint(hi);
            match parse(cuts[mid]) {
                Some(playlist) => {
                    best = Some(playlist);
                    lo = mid + 1;
                }
                None => hi = mid,
            }
        }
        let playlist = best?;
        let first = playlist.segments.first()?;
        let last = playlist.segments.last()?;
        Some(ValidPrefix {
            first: first.seq.value(),
            records: playlist.segments.len(),
            indexed_end: end_of(last.span),
        })
    }
}

struct ValidPrefix {
    first: u32,
    records: usize,
    indexed_end: u64,
}

fn end_of(span: ByteRange) -> u64 {
    span.offset().saturating_add(span.len())
}
