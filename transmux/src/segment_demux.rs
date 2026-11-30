//! One fMP4 Presentation's init segment followed by its media segments,
//! folded into the tracks and samples a caller consumes.
//!
//! An Initialization Section is fed once and every media segment after it is
//! fed to the same streaming [`Mp4Demux`], closed by
//! [`Mp4Input::SegmentEnd`], never concatenated with it
//! (ISO/IEC 14496-12:2026). This stage owns that arrangement and the
//! [`DemuxEvent`] fold around it, so the DASH, Smooth and HLS clients share
//! one implementation.
//!
//! A segment the reader refuses costs only itself: the stage is rebuilt from
//! the same init, so the next segment demuxes as usual. A segment the reader
//! merely tolerates reports its damage and is marked
//! [`SegmentOutput::damaged`].

use alloc::vec::Vec;

use broadcast_core::damage::Damage;

use crate::ir::{
    AbandonReason, DemuxEvent, InputDegradation, Sample, SkippedTrack, TrackId, TrackSpec,
};
use crate::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

use broadcast_common::stage::{Stage, Timestamp};

/// How [`SegmentDemux`] treats a track whose [`TrackSpec::protection`] is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ProtectedTracks {
    /// Report each as a [`SkippedTrack`] (the DASH client's model: it
    /// decrypts AES-128 segments only).
    #[default]
    Report,
    /// Keep them: the caller decrypts sample-encrypted content itself.
    Keep,
}

/// What one [`SegmentDemux::segment`] call produced.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct SegmentOutput {
    /// The segment's samples per track, in the segment's own track order.
    pub tracks: Vec<(TrackId, Vec<Sample>)>,
    /// How many units the reader reported as malformed or truncated.
    pub damaged: usize,
    /// Tracks the reader abandoned, and tracks [`ProtectedTracks::Report`]
    /// left out.
    pub skipped: Vec<SkippedTrack>,
    /// Every damage report the reader published, in order.
    pub damage: Vec<Damage>,
    /// The tracks the init announced (ISO/IEC 14496-12:2026 `moov`), with
    /// protected ones left out under [`ProtectedTracks::Report`].
    pub init_tracks: Vec<TrackSpec>,
}

/// Bytes handed to one [`Mp4Demux::feed`]: a piece of the body, so the
/// caller never hands the stage the whole segment at once even when the
/// stage asks for more.
pub const DEMUX_FEED_BYTES: usize = 64 * 1024;

/// One Presentation's demux stage: the init fed once, every media segment
/// after it.
pub struct SegmentDemux {
    init: Vec<u8>,
    stage: Mp4Demux,
    policy: ProtectedTracks,
    skipped_tracks: alloc::collections::BTreeSet<u32>,
    poisoned: Option<crate::Error>,
    /// The track set the stage keeps across segments, seeded from the init.
    init_tracks: Vec<TrackSpec>,

    /// The init's tracks [`ProtectedTracks::Report`] leaves out, reported once.
    init_skipped: Vec<SkippedTrack>,
    /// The segment being fed, folded as its events arrive.
    pending_output: SegmentOutput,
}

impl core::fmt::Debug for SegmentDemux {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SegmentDemux(Mp4Demux)")
    }
}

impl SegmentDemux {
    /// A stage over `init`, with the init's bytes fed once and its track set
    /// resolved.
    ///
    /// # Errors
    ///
    /// Whatever [`Mp4Demux`] refuses about the init.
    pub fn new(init: &[u8], policy: ProtectedTracks) -> Result<Self, crate::Error> {
        let mut stage = Mp4Demux::sequential(Mp4DemuxConfig::default());
        stage.feed(Mp4Input::Next(init), Timestamp::ZERO)?;
        stage.feed(Mp4Input::SegmentEnd, Timestamp::ZERO)?;
        let init_tracks: Vec<TrackSpec> = stage.init_tracks().cloned().collect();
        let mut skipped_tracks = alloc::collections::BTreeSet::new();
        let mut init_skipped = Vec::new();
        for spec in &init_tracks {
            if let Some(skipped) = protected_data_track(spec, policy) {
                skipped_tracks.insert(spec.track_id.value());
                init_skipped.push(skipped);
            }
        }
        Ok(Self {
            init: init.to_vec(),
            stage,
            policy,
            skipped_tracks,
            poisoned: None,
            init_tracks,
            init_skipped,
            pending_output: SegmentOutput::default(),
        })
    }

    /// Feed one media segment and return its samples. The body goes to the
    /// stage in [`DEMUX_FEED_BYTES`] pieces, draining as it goes, so the
    /// stage never holds the whole segment's events and the caller never
    /// hands it the whole body at once. A segment that begins where the init
    /// ended shares the init's buffer.
    ///
    /// # Errors
    ///
    /// Whatever [`Mp4Demux`] refuses about the segment. The stage is rebuilt
    /// from its init, so the next segment can be fed.
    pub fn segment(&mut self, body: &[u8]) -> Result<SegmentOutput, crate::Error> {
        if let Some(error) = &self.poisoned {
            return Err(error.clone());
        }
        let mut offset = 0usize;
        let mut fed = Ok(());
        while offset < body.len() {
            self.drain();
            let demand = self.stage.demand();
            if demand.saturated {
                break;
            }
            let want = if self.stage.pending_batch().is_some() {
                body.len().saturating_sub(offset)
            } else {
                demand.want_bytes.max(DEMUX_FEED_BYTES)
            };
            let take = body.len().saturating_sub(offset).min(want);
            fed = self.stage.feed(
                Mp4Input::Next(&body[offset..offset.saturating_add(take)]),
                Timestamp::ZERO,
            );
            if fed.is_err() {
                break;
            }
            offset = offset.saturating_add(take);
        }
        let fed = fed.and_then(|()| self.stage.feed(Mp4Input::SegmentEnd, Timestamp::ZERO));
        if let Err(error) = fed {
            self.restart();
            return Err(error);
        }
        self.drain();
        let output = core::mem::take(&mut self.pending_output);
        Ok(self.finish(output))
    }

    /// Give the finished segment its track set, and restart after a damaged
    /// one.
    fn finish(&mut self, mut output: SegmentOutput) -> SegmentOutput {
        if output.damaged > 0 {
            self.restart();
        }
        output.init_tracks = self.init_tracks.clone();
        output
    }

    /// The init's tracks [`ProtectedTracks::Report`] leaves out, as
    /// [`SkippedTrack`]s.
    #[must_use]
    pub fn init_skipped(&self) -> Vec<SkippedTrack> {
        self.init_skipped.clone()
    }

    /// The Initialization Section's modelled tracks, protected ones left out
    /// under [`ProtectedTracks::Report`].
    #[must_use]
    pub fn init_tracks(&self) -> Vec<TrackSpec> {
        self.init_tracks.clone()
    }

    /// Collect the events the stage has published into the segment being
    /// fed, so the stage's own queue never holds a whole segment's worth.
    fn drain(&mut self) {
        while let Some(event) = Stage::poll(&mut self.stage) {
            let parked = core::mem::take(&mut self.pending_output);
            self.on_event(event, parked);
        }
    }

    fn on_event(&mut self, event: DemuxEvent, mut parked: SegmentOutput) {
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                match protected_data_track(&spec, self.policy) {
                    Some(skipped) => {
                        self.skipped_tracks.insert(spec.track_id.value());
                        parked.skipped.push(skipped);
                    }
                    None => match self
                        .init_tracks
                        .iter_mut()
                        .find(|existing| existing.track_id == spec.track_id)
                    {
                        Some(existing) => *existing = spec,
                        None => self.init_tracks.push(spec),
                    },
                }
            }
            DemuxEvent::TrackAbandoned {
                track_id, reason, ..
            } => {
                parked.skipped.push(skipped_from_reason(reason, track_id));
                if let Some(abandoned) = track_id {
                    self.init_tracks.retain(|spec| spec.track_id != abandoned);
                }
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } if !self.skipped_tracks.contains(&track_id.value()) => {
                match parked.tracks.iter_mut().find(|(id, _)| *id == track_id) {
                    Some((_, samples)) => samples.push(sample),
                    None => parked.tracks.push((track_id, alloc::vec![sample])),
                }
            }
            DemuxEvent::InputDegraded { kind, .. } => {
                if matches!(
                    kind,
                    InputDegradation::MalformedUnit { .. } | InputDegradation::TruncatedUnit { .. }
                ) {
                    parked.damaged = parked.damaged.saturating_add(1);
                }
            }
            DemuxEvent::Damage(report) => parked.damage.push(report),
            _ => {}
        }
        self.pending_output = parked;
    }

    /// Rebuild the stage from its init after a damaged segment: the reader's
    /// per-track state dies with the old stage, so a fresh one is fed the init
    /// and seeded before the next segment.
    pub fn restart(&mut self) {
        match Self::new(&self.init, self.policy) {
            Ok(fresh) => {
                self.stage = fresh.stage;
                self.skipped_tracks = fresh.skipped_tracks;
                self.init_tracks = fresh.init_tracks;
                self.init_skipped = fresh.init_skipped;
            }
            Err(error) => self.poisoned = Some(error),
        }
    }
}

/// The reader's `TrackAbandoned` reason as the [`SkippedTrack`] a client
/// reports.
#[must_use]
pub fn skipped_from_reason(reason: AbandonReason, track_id: Option<TrackId>) -> SkippedTrack {
    let (fourcc, text) = match reason {
        AbandonReason::UnsupportedSampleEntry { fourcc, detail } => {
            let fourcc = alloc::string::String::from_utf8_lossy(&fourcc).into_owned();
            let text = match detail {
                Some(detail) => alloc::format!("sample entry '{fourcc}' rejected: {detail}"),
                None => alloc::format!(
                    "sample entry '{fourcc}' has no CodecConfig reconstruction in this crate"
                ),
            };
            (fourcc, text)
        }
        AbandonReason::UnsupportedCodec => (
            alloc::string::String::from("unknown"),
            alloc::string::String::from(
                "sample entry 'unknown' has no CodecConfig reconstruction in this crate",
            ),
        ),
        AbandonReason::MalformedTrack { expected } => (
            alloc::string::String::from("unknown"),
            alloc::format!("unexpected box: expected {expected}"),
        ),
        other => (
            alloc::string::String::from("unknown"),
            alloc::string::String::from(other.name()),
        ),
    };
    let mut skipped = SkippedTrack::new(fourcc, text);
    skipped.track_id = track_id;
    skipped
}

/// A sample-encrypted track [`ProtectedTracks::Report`] leaves out, as the
/// [`SkippedTrack`] the caller reports.
fn protected_data_track(spec: &TrackSpec, policy: ProtectedTracks) -> Option<SkippedTrack> {
    if policy == ProtectedTracks::Keep {
        return None;
    }
    spec.protection.as_ref()?;
    let fourcc = if spec.config.is_audio() {
        "enca"
    } else {
        "encv"
    };
    let mut skipped = SkippedTrack::new(
        alloc::string::String::from(fourcc),
        alloc::string::String::from("CENC/CBCS sample encryption is not supported by this client"),
    );
    skipped.track_id = Some(spec.track_id);
    Some(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    /// The data bytes the whole init-plus-segment image demuxes to, per track.
    fn folded_whole(bytes: &[u8]) -> Vec<(TrackId, Vec<Vec<u8>>)> {
        let media = crate::collect::media_from_mp4(bytes, crate::collect::CollectMode::Seekable)
            .expect("the image demuxes");
        media
            .tracks
            .into_iter()
            .filter(|track| !track.samples.is_empty())
            .map(|track| {
                (
                    track.spec.track_id,
                    track
                        .samples
                        .into_iter()
                        .map(|sample| sample.data.to_vec())
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect()
    }

    fn samples_of(output: &SegmentOutput) -> Vec<(TrackId, Vec<Vec<u8>>)> {
        output
            .tracks
            .iter()
            .filter(|(_, samples)| !samples.is_empty())
            .map(|(id, samples)| {
                (
                    *id,
                    samples.iter().map(|sample| sample.data.to_vec()).collect(),
                )
            })
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect()
    }

    fn image(init: &[u8], segment: &[u8]) -> Vec<u8> {
        let mut image = init.to_vec();
        image.extend_from_slice(segment);
        image
    }

    #[test]
    fn a_real_init_and_segment_fold_to_the_same_samples_as_the_whole_image() {
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let segment = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let mut demux = SegmentDemux::new(&init, ProtectedTracks::Report).expect("init parses");
        let output = demux.segment(&segment).expect("segment demuxes");

        let expected = folded_whole(&image(&init, &segment));
        assert!(!expected.is_empty(), "the fixture carries samples");
        assert_eq!(samples_of(&output), expected);
        assert_eq!(output.damaged, 0);
        assert!(output.skipped.is_empty());
    }

    #[test]
    fn a_segment_the_reader_refuses_costs_only_itself() {
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let segment = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let mut demux = SegmentDemux::new(&init, ProtectedTracks::Report).expect("init parses");
        let output = demux.segment(&segment).expect("segment demuxes");
        assert_eq!(samples_of(&output), folded_whole(&image(&init, &segment)));
    }

    #[test]
    fn a_protected_track_is_reported_and_left_out() {
        let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
        let mut demux = SegmentDemux::new(&init, ProtectedTracks::Keep).expect("init parses");
        let segment = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
        let kept = demux.segment(&segment).expect("segment demuxes");
        assert!(kept.skipped.is_empty());
        assert!(!kept.tracks.is_empty());
    }
}

#[cfg(test)]
mod fold_tests {
    use super::*;
    use crate::ir::EventProvenance;

    fn opaque(track_id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(track_id),
            broadcast_core::timescale::Timescale::MICROS,
            crate::CodecConfig::Data {
                identity: crate::ir::DataIdentity::Mp4 {
                    handler: *b"meta",
                    sample_entry: alloc::vec::Vec::new().into(),
                },
            },
        )
    }

    fn degraded(position: u64) -> DemuxEvent {
        DemuxEvent::InputDegraded {
            track: None,
            kind: InputDegradation::TruncatedUnit { position },
            provenance: EventProvenance::default(),
        }
    }

    fn abandoned(track_id: u32) -> DemuxEvent {
        DemuxEvent::TrackAbandoned {
            track_id: Some(TrackId::new(track_id)),
            reason: AbandonReason::UnsupportedCodec,
            provenance: EventProvenance::default(),
        }
    }

    fn stage() -> SegmentDemux {
        SegmentDemux::new(&[], ProtectedTracks::Report).expect("an empty init")
    }

    impl SegmentDemux {
        fn drain_test(&mut self, events: Vec<DemuxEvent>) {
            for event in events {
                let parked = core::mem::take(&mut self.pending_output);
                self.on_event(event, parked);
            }
        }
    }

    #[test]
    fn a_degraded_unit_is_counted_and_reported_as_nothing_itself() {
        let mut demux = stage();
        demux.drain_test(vec![degraded(640)]);
        assert_eq!(demux.pending_output.damaged, 1);
        assert!(demux.pending_output.damage.is_empty());
    }

    #[test]
    fn the_readers_own_report_is_forwarded_verbatim() {
        let report = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::Resynchronised,
            broadcast_core::damage::Severity::Degraded,
            "box",
        );
        let mut demux = stage();
        demux.drain_test(vec![DemuxEvent::damage(report.clone())]);
        assert_eq!(demux.pending_output.damage, vec![report]);
    }

    #[test]
    fn an_abandoned_track_leaves_the_open_set() {
        let mut demux = stage();
        demux.drain_test(vec![DemuxEvent::TrackAdded(opaque(2)), abandoned(2)]);
        let skipped = demux.pending_output.skipped.clone();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].track_id, Some(TrackId::new(2)));
        assert!(demux.init_tracks.is_empty(), "the track is no longer open");
    }
}
