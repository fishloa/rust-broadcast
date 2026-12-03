//! The presentation start an edit list states for one track — ISO/IEC
//! 14496-12:2026 §8.6.6 (`private/specs-verified/mpeg/isobmff/edit-and-sampletable.md`).
//!
//! An `elst` maps a track's presentation timeline onto its media timeline: an
//! empty edit (`media_time == -1`) delays the track by its `edit_duration`
//! (movie timescale), and a media edit starts playing the media at its
//! `media_time` (media timescale). [`resolve_edit_list`] is the one place that
//! turns the entry list into a single signed shift in media ticks, to add to a
//! sample's decode and composition time to read it on the presentation
//! timeline. The shape it cannot express (a second distinct media edit, a rate
//! other than one, a dwell) is reported as an [`EditFinding`], never refused.

use alloc::vec::Vec;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::timescale::{Rounding, Timescale, rescale, rescale_i64};

use crate::timing::EditListEntry;

const EMPTY_EDIT: i64 = -1;
const NORMAL_RATE: i16 = 1;
/// The largest composition offset a sample time can carry past its decode
/// time; a shift must leave room for it.
const COMPOSITION_MARGIN: i64 = i32::MAX as i64;

/// One thing in an edit list that the resolved shift does not express.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditFinding {
    /// The list has no media edit, only empty edits: no media is presented.
    NoMediaEdit,
    /// A media edit that does not continue the previous one seamlessly (a cut,
    /// a repeat, a reorder, or an empty edit after the first media edit).
    /// `index` is the entry's position in the list.
    NotContiguous {
        /// Position of the entry in the list.
        index: usize,
    },
    /// An entry plays at a rate other than one, or dwells (rate zero).
    /// `index` is the entry's position in the list.
    RateNotUnit {
        /// Position of the entry in the list.
        index: usize,
    },
    /// A `media_time` below the `-1` that marks an empty edit.
    InvalidMediaTime {
        /// Position of the entry in the list.
        index: usize,
    },
    /// The shift the list resolves to cannot be added to the track's sample
    /// times without leaving the 64-bit timeline (a leading empty edit of
    /// near-unbounded length); the shift is ignored for the whole track, which
    /// plays from the times its sample tables state.
    ShiftNotRepresentable,
}

impl EditFinding {
    /// A short, stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoMediaEdit => "no media edit",
            Self::NotContiguous { .. } => "edit is not contiguous",
            Self::RateNotUnit { .. } => "edit rate is not one",
            Self::InvalidMediaTime { .. } => "invalid media time",
            Self::ShiftNotRepresentable => "edit shift not representable",
        }
    }
}

broadcast_core::impl_spec_display!(EditFinding);

impl From<EditFinding> for Damage {
    fn from(finding: EditFinding) -> Self {
        Damage::new(
            DamageKind::MetadataSkipped,
            Severity::Degraded,
            finding.name(),
        )
    }
}

/// What an edit list does to one track's timeline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditTimeline {
    shift: i64,
    findings: Vec<EditFinding>,
}

impl EditTimeline {
    fn unrepresentable(mut findings: Vec<EditFinding>) -> Self {
        findings.push(EditFinding::ShiftNotRepresentable);
        Self { shift: 0, findings }
    }

    /// Media ticks to add to a decode or composition time to read it on the
    /// presentation timeline: the leading empty edits, less the media time the
    /// first media edit starts at. Zero for a track with no edit list.
    #[must_use]
    pub const fn shift(&self) -> i64 {
        self.shift
    }

    /// What the list states that the shift does not express.
    #[must_use]
    pub fn findings(&self) -> &[EditFinding] {
        &self.findings
    }
}

fn is_unit_rate(entry: &EditListEntry) -> bool {
    entry.media_rate_integer == NORMAL_RATE && entry.media_rate_fraction == 0
}

/// Resolve `edits` (`segment_duration` in `movie`, `media_time` in `media`
/// ticks) into the shift of §8.6.6's start rule.
///
/// The leading empty edits sum to the presentation delay; the first media edit
/// at unit rate removes the media time it starts at. A first media edit that
/// dwells or plays at another rate contributes only the delay. Every entry
/// after the first media edit is checked against it: a following media edit
/// that starts where the previous one ended is a seamless continuation and
/// says nothing; anything else is an [`EditFinding`].
#[must_use]
pub fn resolve_edit_list(
    edits: &[EditListEntry],
    movie: Timescale,
    media: Timescale,
) -> EditTimeline {
    let mut delay: i64 = 0;
    let mut first: Option<(usize, &EditListEntry)> = None;
    let mut findings = Vec::new();
    let mut media_end: Option<i64> = None;
    for (index, entry) in edits.iter().enumerate() {
        let exact = rescale(
            i128::from(entry.segment_duration),
            movie,
            media,
            Rounding::Nearest,
        );
        let span = i64::try_from(exact).unwrap_or(i64::MAX);
        if entry.media_time < EMPTY_EDIT {
            findings.push(EditFinding::InvalidMediaTime { index });
            continue;
        }
        if entry.media_time == EMPTY_EDIT {
            if first.is_none() {
                match i64::try_from(exact)
                    .ok()
                    .and_then(|span| delay.checked_add(span))
                {
                    Some(total) => delay = total,
                    None => return EditTimeline::unrepresentable(findings),
                }
            } else {
                findings.push(EditFinding::NotContiguous { index });
            }
            continue;
        }
        if !is_unit_rate(entry) {
            findings.push(EditFinding::RateNotUnit { index });
            first.get_or_insert((index, entry));
            media_end = None;
            continue;
        }
        match (first, media_end) {
            (None, _) => {
                first = Some((index, entry));
                media_end = Some(entry.media_time.saturating_add(span));
            }
            (Some(_), Some(end)) if end == entry.media_time => {
                media_end = Some(end.saturating_add(span));
            }
            _ => findings.push(EditFinding::NotContiguous { index }),
        }
    }
    let shift = match first {
        Some((_, entry)) if is_unit_rate(entry) => match delay.checked_sub(entry.media_time) {
            Some(shift) => shift,
            None => return EditTimeline::unrepresentable(findings),
        },
        Some(_) => delay,
        None => {
            if !edits.is_empty() {
                findings.push(EditFinding::NoMediaEdit);
            }
            0
        }
    };
    EditTimeline { shift, findings }
}

/// One track's edit list with the media timescale it is read in.
#[derive(Debug, Clone, Copy)]
pub struct TrackEdits<'a> {
    /// The `elst` entries, unapplied.
    pub edits: &'a [EditListEntry],
    /// The track's `mdhd` timescale.
    pub timescale: Timescale,
    /// The track's `mdhd` duration in that timescale, `0` when it is not
    /// known: the shift must leave the track's last time on the 64-bit
    /// timeline.
    pub duration: u64,
}

/// Resolve every track's edit list of one movie onto a common presentation
/// timeline, in `tracks` order.
///
/// Each track resolves by [`resolve_edit_list`]; the shifts are then measured
/// from the track the lists delay least, so the inter-track offsets are the
/// file's and no track starts earlier than the timeline origin the file
/// stores. A movie in which no edit list pulls a track back is unchanged by
/// the measuring.
#[must_use]
pub fn resolve_movie_edits(movie: Timescale, tracks: &[TrackEdits<'_>]) -> Vec<EditTimeline> {
    let mut timelines: Vec<EditTimeline> = tracks
        .iter()
        .map(|track| resolve_edit_list(track.edits, movie, track.timescale))
        .collect();
    let earliest = tracks
        .iter()
        .zip(&timelines)
        .filter(|(_, timeline)| timeline.shift < 0)
        .min_by(|(a, left), (b, right)| {
            let left = i128::from(left.shift) * i128::from(b.timescale.get());
            let right = i128::from(right.shift) * i128::from(a.timescale.get());
            left.cmp(&right)
        })
        .map(|(track, timeline)| (track.timescale, timeline.shift));
    if let Some((origin_scale, origin_shift)) = earliest {
        for (track, timeline) in tracks.iter().zip(&mut timelines) {
            let moved = rescale(
                i128::from(origin_shift),
                origin_scale,
                track.timescale,
                Rounding::Nearest,
            );
            match i64::try_from(moved)
                .ok()
                .and_then(|origin| timeline.shift.checked_sub(origin))
            {
                Some(shift) => timeline.shift = shift,
                None => {
                    *timeline =
                        EditTimeline::unrepresentable(core::mem::take(&mut timeline.findings))
                }
            }
        }
    }
    for (track, timeline) in tracks.iter().zip(&mut timelines) {
        let horizon = i64::try_from(track.duration).unwrap_or(i64::MAX);
        if horizon
            .checked_add(COMPOSITION_MARGIN)
            .and_then(|end| end.checked_add(timeline.shift))
            .is_none()
            && !timeline
                .findings
                .contains(&EditFinding::ShiftNotRepresentable)
        {
            *timeline = EditTimeline::unrepresentable(core::mem::take(&mut timeline.findings));
        }
    }
    timelines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(value: u32) -> Timescale {
        Timescale::try_new(value).expect("non-zero")
    }

    fn edit(duration: u64, media_time: i64) -> EditListEntry {
        EditListEntry {
            segment_duration: duration,
            media_time,
            media_rate_integer: 1,
            media_rate_fraction: 0,
        }
    }

    #[test]
    fn no_edit_list_shifts_nothing() {
        let timeline = resolve_edit_list(&[], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 0);
        assert!(timeline.findings().is_empty());
    }

    #[test]
    fn an_empty_edit_delays_in_media_ticks() {
        let timeline = resolve_edit_list(&[edit(23, -1), edit(3000, 0)], ts(1000), ts(44_100));
        assert_eq!(timeline.shift(), 1014);
        assert!(timeline.findings().is_empty());
    }

    #[test]
    fn a_skipped_media_time_is_removed() {
        let timeline = resolve_edit_list(&[edit(3000, 7200)], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), -7200);
        assert!(timeline.findings().is_empty());
    }

    #[test]
    fn delay_and_skip_combine() {
        let timeline = resolve_edit_list(&[edit(23, -1), edit(3000, 7200)], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 2070 - 7200);
    }

    #[test]
    fn a_continuing_media_edit_is_expressible() {
        let edits = [edit(1000, 0), edit(1000, 90_000)];
        let timeline = resolve_edit_list(&edits, ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 0);
        assert!(timeline.findings().is_empty());
    }

    #[test]
    fn a_cut_is_reported_and_the_first_edit_applies() {
        let edits = [edit(1000, 0), edit(1000, 270_000)];
        let timeline = resolve_edit_list(&edits, ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 0);
        assert_eq!(
            timeline.findings(),
            &[EditFinding::NotContiguous { index: 1 }]
        );
    }

    #[test]
    fn a_dwell_and_a_rate_are_reported_and_only_the_delay_applies() {
        let mut dwell = edit(500, 9000);
        dwell.media_rate_integer = 0;
        let timeline = resolve_edit_list(&[edit(10, -1), dwell], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 900);
        assert_eq!(
            timeline.findings(),
            &[EditFinding::RateNotUnit { index: 1 }]
        );
    }

    #[test]
    fn tracks_are_measured_from_the_one_delayed_least() {
        let video = [edit(23, -1), edit(3000, 7200)];
        let audio = [edit(3000, 0)];
        let timelines = resolve_movie_edits(
            ts(1000),
            &[
                TrackEdits {
                    edits: &video,
                    timescale: ts(90_000),
                    duration: 0,
                },
                TrackEdits {
                    edits: &audio,
                    timescale: ts(44_100),
                    duration: 0,
                },
            ],
        );
        assert_eq!(timelines[0].shift(), 0);
        assert_eq!(timelines[1].shift(), 2514);
    }

    #[test]
    fn a_movie_without_a_pull_back_is_unchanged() {
        let video = [edit(23, -1), edit(3000, 0)];
        let timelines = resolve_movie_edits(
            ts(1000),
            &[TrackEdits {
                edits: &video,
                timescale: ts(90_000),
                duration: 0,
            }],
        );
        assert_eq!(timelines[0].shift(), 2070);
    }

    #[test]
    fn only_empty_edits_report_no_media() {
        let timeline = resolve_edit_list(&[edit(10, -1)], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 0);
        assert_eq!(timeline.findings(), &[EditFinding::NoMediaEdit]);
    }

    #[test]
    fn an_unbounded_empty_edit_is_reported_and_shifts_nothing() {
        let timeline =
            resolve_edit_list(&[edit(u64::MAX, -1), edit(3000, 0)], ts(1000), ts(90_000));
        assert_eq!(timeline.shift(), 0);
        assert_eq!(timeline.findings(), &[EditFinding::ShiftNotRepresentable]);
    }

    #[test]
    fn two_empty_edits_that_overflow_together_are_reported() {
        let timeline = resolve_edit_list(
            &[
                edit(i64::MAX as u64, -1),
                edit(i64::MAX as u64, -1),
                edit(10, 0),
            ],
            ts(1000),
            ts(1000),
        );
        assert_eq!(timeline.shift(), 0);
        assert_eq!(timeline.findings(), &[EditFinding::ShiftNotRepresentable]);
    }

    #[test]
    fn a_shift_that_leaves_no_room_for_the_track_is_reported_for_the_whole_track() {
        let late = [edit(i64::MAX as u64, -1), edit(10, 0)];
        let normal = [edit(23, -1), edit(3000, 0)];
        let timelines = resolve_movie_edits(
            ts(1000),
            &[
                TrackEdits {
                    edits: &late,
                    timescale: ts(1000),
                    duration: 10,
                },
                TrackEdits {
                    edits: &normal,
                    timescale: ts(1000),
                    duration: 10,
                },
            ],
        );
        assert_eq!(timelines[0].shift(), 0);
        assert_eq!(
            timelines[0].findings(),
            &[EditFinding::ShiftNotRepresentable]
        );
        assert_eq!(timelines[1].shift(), 23);
        assert!(timelines[1].findings().is_empty());
    }
}
