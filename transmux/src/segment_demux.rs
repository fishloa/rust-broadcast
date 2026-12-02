//! One fMP4 Initialization Section followed by its media segments, each
//! segment's [`DemuxEvent`]s folded into what a client consumes.
//!
//! The init is fed once to a streaming [`Mp4Demux`] and every media segment
//! after it is fed to the same stage, closed by [`Mp4Input::SegmentEnd`],
//! never concatenated with the init (ISO/IEC 14496-12:2026). The body of a
//! segment reaches the stage in whatever pieces the caller hands
//! [`SegmentDemux::feed`], so the caller decides how much of it is in memory.
//!
//! The stage carries no client policy: what a sample-encrypted track means,
//! whether a damaged segment restarts the stage and how a skipped track is
//! reported stay with the DASH, Smooth and HLS clients. They share this one
//! stage lifecycle and one event fold.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::damage::Damage;

use crate::ir::{AbandonReason, DemuxEvent, InputDegradation, Sample, SkippedTrack, TrackSpec};

use crate::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use broadcast_core::ids::TrackId;

use broadcast_core::stage::{Instant, Stage};

/// A track announcement, in the order the reader published it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum TrackChange {
    /// [`DemuxEvent::TrackAdded`].
    Added(TrackSpec),
    /// [`DemuxEvent::TrackUpdated`].
    Updated(TrackSpec),
    /// [`DemuxEvent::TrackAbandoned`].
    Abandoned {
        /// The abandoned track, when the reader reached its header.
        track_id: Option<TrackId>,
        /// Why the reader gave it up.
        reason: AbandonReason,
    },
}

/// What the stage published while one unit (the init, or one media segment)
/// was fed.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct SegmentEvents {
    /// Track announcements, in order.
    pub changes: Vec<TrackChange>,
    /// The unit's samples per track, tracks in the order their first sample
    /// arrived.
    pub samples: Vec<(TrackId, Vec<Sample>)>,
    /// How many units the reader signalled as malformed or truncated.
    pub damaged: usize,
    /// Every damage report the reader published, in order.
    pub damage: Vec<Damage>,
}

impl SegmentEvents {
    fn on_event(&mut self, event: DemuxEvent) {
        match event {
            DemuxEvent::TrackAdded(spec) => self.changes.push(TrackChange::Added(spec)),
            DemuxEvent::TrackUpdated(spec) => self.changes.push(TrackChange::Updated(spec)),
            DemuxEvent::TrackAbandoned {
                track_id, reason, ..
            } => self
                .changes
                .push(TrackChange::Abandoned { track_id, reason }),
            DemuxEvent::Sample {
                track_id, sample, ..
            } => match self.samples.iter_mut().find(|(id, _)| *id == track_id) {
                Some((_, samples)) => samples.push(sample),
                None => self.samples.push((track_id, alloc::vec![sample])),
            },
            DemuxEvent::InputDegraded { kind, .. } => {
                if matches!(
                    kind,
                    InputDegradation::MalformedUnit { .. } | InputDegradation::TruncatedUnit { .. }
                ) {
                    self.damaged = self.damaged.saturating_add(1);
                }
            }
            DemuxEvent::Damage(report) => self.damage.push(report),
            _ => {}
        }
    }
}

/// One Initialization Section's streaming demux stage: the init fed once,
/// every media segment after it.
pub struct SegmentDemux {
    stage: Mp4Demux,
}

impl core::fmt::Debug for SegmentDemux {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SegmentDemux(Mp4Demux)")
    }
}

impl SegmentDemux {
    /// A stage with `init` fed as one unit, and what reading it published.
    ///
    /// A caller that restarts after a segment it cannot use builds a new
    /// stage from the same init; the stage keeps no copy of it.
    ///
    /// # Errors
    ///
    /// Whatever [`Mp4Demux`] refuses about the init.
    pub fn new(
        init: &[u8],
        limits: isobmff::Limits,
    ) -> Result<(Self, SegmentEvents), crate::Error> {
        let mut demux = Self {
            stage: Mp4Demux::sequential(Mp4DemuxConfig::new(limits)),
        };
        demux.feed(init)?;
        let events = demux.end_segment()?;
        Ok((demux, events))
    }

    /// The init's modelled tracks ([`Mp4Demux::init_tracks`]).
    pub fn init_tracks(&self) -> impl Iterator<Item = &TrackSpec> + '_ {
        self.stage.init_tracks()
    }

    /// Feed the next piece of the current media segment.
    ///
    /// # Errors
    ///
    /// Whatever [`Mp4Demux`] refuses; the stage is then unusable and the
    /// caller builds a new one from the init.
    pub fn feed(&mut self, piece: &[u8]) -> Result<(), crate::Error> {
        self.stage.feed(Mp4Input::Next(piece), Instant::ZERO)
    }

    /// Close the current media segment and fold what it published.
    ///
    /// # Errors
    ///
    /// Whatever [`Mp4Demux`] refuses; the stage is then unusable and the
    /// caller builds a new one from the init.
    pub fn end_segment(&mut self) -> Result<SegmentEvents, crate::Error> {
        self.stage.feed(Mp4Input::SegmentEnd, Instant::ZERO)?;
        let mut events = SegmentEvents::default();
        while let Some(event) = self.stage.poll() {
            events.on_event(event);
        }
        Ok(events)
    }

    /// Feed `body` as one piece and close it.
    ///
    /// # Errors
    ///
    /// As [`Self::feed`] and [`Self::end_segment`].
    pub fn segment(&mut self, body: &[u8]) -> Result<SegmentEvents, crate::Error> {
        self.feed(body)?;
        self.end_segment()
    }
}

/// The four-CC and reason text a client reports for a track the reader
/// abandoned, as a [`SkippedTrack`].
#[must_use]
pub fn skipped_from_reason(reason: AbandonReason, track_id: Option<TrackId>) -> SkippedTrack {
    let (fourcc, text) = match reason {
        AbandonReason::UnsupportedSampleEntry { fourcc, detail } => {
            let fourcc = String::from_utf8_lossy(&fourcc).into_owned();
            let text = match detail {
                Some(detail) => alloc::format!("sample entry '{fourcc}' rejected: {detail}"),
                None => alloc::format!(
                    "sample entry '{fourcc}' has no CodecConfig reconstruction in this crate"
                ),
            };
            (fourcc, text)
        }
        AbandonReason::UnsupportedCodec => (
            String::from("unknown"),
            String::from("sample entry 'unknown' has no CodecConfig reconstruction in this crate"),
        ),
        AbandonReason::MalformedTrack { expected } => (
            String::from("unknown"),
            alloc::format!("unexpected box: expected {expected}"),
        ),
        other => (String::from("unknown"), String::from(other.name())),
    };
    let mut skipped = SkippedTrack::new(fourcc, text);
    skipped.track_id = track_id;
    skipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::EventProvenance;
    use alloc::collections::BTreeMap;
    use broadcast_core::damage::{DamageKind, Severity};

    fn payloads(samples: &[(TrackId, Vec<Sample>)]) -> BTreeMap<TrackId, Vec<Vec<u8>>> {
        samples
            .iter()
            .map(|(id, samples)| (*id, samples.iter().map(|s| s.data.to_vec()).collect()))
            .collect()
    }

    fn whole_image(init: &[u8], segment: &[u8]) -> BTreeMap<TrackId, Vec<Vec<u8>>> {
        let mut image = init.to_vec();
        image.extend_from_slice(segment);
        crate::collect::media_from_mp4(&image, crate::collect::CollectMode::Seekable)
            .expect("the image demuxes")
            .tracks
            .into_iter()
            .filter(|track| !track.samples.is_empty())
            .map(|track| {
                let data = track.samples.iter().map(|s| s.data.to_vec()).collect();
                (track.spec.track_id, data)
            })
            .collect()
    }

    fn damage_first_moof(segment: &[u8]) -> Vec<u8> {
        let mut damaged = segment.to_vec();
        let moof = damaged
            .windows(4)
            .position(|w| w == b"moof")
            .expect("a moof in the segment");
        damaged[moof + 8..moof + 12].copy_from_slice(&2u32.to_be_bytes());
        damaged
    }

    #[test]
    fn a_real_init_and_segment_fold_to_the_same_samples_as_the_whole_image() {
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let segment = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let (mut demux, init_events) =
            SegmentDemux::new(&init, test_harness::isobmff_limits()).expect("init parses");
        assert!(init_events.samples.is_empty());
        assert!(demux.init_tracks().next().is_some());
        let events = demux.segment(&segment).expect("segment demuxes");
        let expected = whole_image(&init, &segment);
        assert!(!expected.is_empty(), "the fixture carries samples");
        assert_eq!(payloads(&events.samples), expected);
        assert_eq!(events.damaged, 0);
        assert!(events.damage.is_empty());
    }

    #[test]
    fn a_segment_fed_in_pieces_folds_as_the_whole_body() {
        const PIECE: usize = 1000;
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let segment = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let (mut demux, _) =
            SegmentDemux::new(&init, test_harness::isobmff_limits()).expect("init parses");
        for piece in segment.chunks(PIECE) {
            demux.feed(piece).expect("piece accepted");
        }
        let events = demux.end_segment().expect("segment closes");
        assert_eq!(payloads(&events.samples), whole_image(&init, &segment));
    }

    #[test]
    fn a_damaged_segment_costs_only_itself() {
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let first = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let second = test_fixtures::read("hls/cmaf-fmp4/index1.m4s");
        let (mut demux, _) =
            SegmentDemux::new(&init, test_harness::isobmff_limits()).expect("init parses");
        let damaged = demux
            .segment(&damage_first_moof(&first))
            .expect("tolerated");
        assert_eq!(damaged.damaged, 1, "{damaged:?}");
        let clean = demux.segment(&second).expect("the next segment demuxes");
        assert_eq!(clean.damaged, 0);
        assert_eq!(payloads(&clean.samples), whole_image(&init, &second));
    }

    fn degraded(kind: InputDegradation) -> DemuxEvent {
        DemuxEvent::input_degraded(None, kind, EventProvenance::default())
    }

    #[test]
    fn a_degraded_unit_marks_the_segment_and_reports_nothing_itself() {
        let mut events = SegmentEvents::default();
        events.on_event(degraded(InputDegradation::TruncatedUnit { position: 640 }));
        assert_eq!(events.damaged, 1);
        assert!(
            events.damage.is_empty(),
            "the report is the reader's own, never derived from the signal"
        );
    }

    #[test]
    fn a_run_of_the_same_damage_is_counted_once_per_unit_and_never_reported() {
        let mut events = SegmentEvents::default();
        for position in 0..8u64 {
            events.on_event(degraded(InputDegradation::MalformedUnit { position }));
        }
        assert_eq!(events.damaged, 8, "every damaged unit is counted");
        assert!(events.damage.is_empty(), "{:?}", events.damage);
    }

    #[test]
    fn one_reader_report_beside_its_signal_is_one_report() {
        let mut events = SegmentEvents::default();
        events.on_event(degraded(InputDegradation::MalformedUnit { position: 640 }));
        let report = Damage::new(
            DamageKind::Resynchronised,
            Severity::Degraded,
            "malformed-fragment",
        )
        .with_byte_range(broadcast_core::range::ByteRange::new(640, 0));
        events.on_event(DemuxEvent::damage(report.clone()));
        assert_eq!(events.damage, vec![report]);
    }

    #[test]
    fn the_readers_own_report_is_forwarded_verbatim() {
        let report = Damage::new(DamageKind::Resynchronised, Severity::Degraded, "box")
            .with_byte_range(broadcast_core::range::ByteRange::new(16, 4));
        let mut events = SegmentEvents::default();
        events.on_event(DemuxEvent::damage(report.clone()));
        assert_eq!(events.damage, vec![report]);
    }

    #[test]
    fn a_clean_segment_reports_nothing() {
        let events = SegmentEvents::default();
        assert!(events.damage.is_empty());
        assert_eq!(events.damaged, 0);
    }

    #[test]
    fn an_abandoned_track_keeps_its_place_among_the_announcements() {
        let mut events = SegmentEvents::default();
        events.on_event(DemuxEvent::TrackAbandoned {
            track_id: Some(TrackId::new(2)),
            reason: AbandonReason::UnsupportedCodec,
            provenance: EventProvenance::default(),
        });
        assert!(matches!(
            events.changes.as_slice(),
            [TrackChange::Abandoned { track_id: Some(id), reason: AbandonReason::UnsupportedCodec }]
                if *id == TrackId::new(2)
        ));
        let skipped = skipped_from_reason(AbandonReason::UnsupportedCodec, Some(TrackId::new(2)));
        assert_eq!(skipped.fourcc, "unknown");
        assert_eq!(skipped.track_id, Some(TrackId::new(2)));
    }
}
