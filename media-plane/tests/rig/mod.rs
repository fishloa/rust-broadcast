//! What the tests of a segmented programme share: its trunks, the trunk of
//! a separate audio rendition and the segmenter's configuration.

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use media_plane::segmenter::audio::{AudioFollower, AudioFollowerLimits};
use media_plane::segmenter::program::{
    IdrWaitBound, SegmenterConfig, SegmenterLimits, SegmenterTargets, SiblingTrunks,
    TsHlsIdrFallback,
};
use media_plane::segmenter::subtitle::SubtitleFollower;
use media_plane::trunk::{Trunk, TrunkConfig, TrunkLimits, TrunkWriter};
use test_harness::values::nz;
use transmux::TrackSpec;

/// For how many part targets the segmenter waits for the video.
pub const ANCHOR_WAIT_PARTS: u32 = 3;

/// The trunks that separate audio renditions are written into.
pub struct AudioTrunks(pub Vec<Arc<Trunk>>);

impl SiblingTrunks for AudioTrunks {
    fn build_audio_followers(
        &self,
        _: &Trunk,
        mapped: &[(usize, TrackSpec)],
        target: Duration,
        part: Duration,
        now: Instant,
    ) -> Vec<AudioFollower> {
        let limits = AudioFollowerLimits::for_profile(Profile::Server);
        let build = |(index, spec): &(usize, TrackSpec)| {
            AudioFollower::try_new(spec, self.0.get(*index)?, target, part, limits, now)
        };
        mapped.iter().filter_map(build).collect()
    }

    fn build_subtitle_followers(
        &self,
        _: &Trunk,
        _: &[TrackSpec],
        _: Instant,
    ) -> Vec<SubtitleFollower> {
        Vec::new()
    }
}

pub fn trunk() -> (Arc<Trunk>, TrunkWriter) {
    let limits = TrunkLimits::for_profile(Profile::Server)
        .with_timed_capacity(nz(1 << 14))
        .with_segment_capacity(nz(1 << 12))
        .with_part_capacity(nz(1 << 14));
    let trunk = Trunk::new(TrunkConfig::new(limits));
    let writer = trunk.writer().expect("writer");
    (trunk, writer)
}

/// A live multiplex whose segmenter waits
/// [`ANCHOR_WAIT_PARTS`] for the video;
/// the sound in the video's segments, or `split` into a rendition.
pub fn config(split: bool, target_duration: Duration, part_target: Duration) -> SegmenterConfig {
    let limits = SegmenterLimits::for_profile(Profile::Server)
        .with_anchor_wait(part_target * ANCHOR_WAIT_PARTS);
    let targets = SegmenterTargets {
        target_duration,
        part_target,
        window_segments_cap: nz(6),
        ts_idr_fallback: TsHlsIdrFallback::Never(IdrWaitBound {
            targets: 3,
            floor: Duration::from_secs(10),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Server)),
    };
    let config = SegmenterConfig::new(limits, targets).with_live_multiplex(true);
    if split {
        let first = transmux::audio_profile::AudioTrackSelector::Index(0);
        config.with_audio_rendition_sources(vec![first])
    } else {
        config
    }
}
