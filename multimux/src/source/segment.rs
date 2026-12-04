//! Thin glue over `media_plane::segmenter::program::ProgramSegmenter`.

use std::collections::HashMap;

use media_plane::ingress::{IngestDriver, IngestSession, ProgramId};
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterTargets, SiblingTrunks,
};
use media_plane::trunk::Trunk;

use crate::route::RouteHandle;

impl SiblingTrunks for RouteHandle {
    fn build_audio_followers(
        &self,
        trunk: &Trunk,
        mapped: &[(usize, transmux::pipeline::TrackSpec)],
        target_duration: std::time::Duration,
        part_target: std::time::Duration,
    ) -> Vec<media_plane::segmenter::audio::AudioFollower> {
        // Delegate to split_audio's core builder (applies init to origin).
        crate::source::split_audio::build_core_followers(
            self,
            trunk,
            mapped,
            target_duration,
            part_target,
        )
    }

    fn build_subtitle_followers(
        &self,
        trunk: &Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
    ) -> Vec<media_plane::segmenter::subtitle::SubtitleFollower> {
        crate::source::split_subtitle::build_followers(self, trunk, tracks)
    }
}

/// Sample bytes the IDR-fallback hold keeps before it restarts: 32 MiB.
const IDR_HOLD_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Video samples the start gate drops while waiting for a sync sample before
/// it opens anyway: 1800, about 30 s at 60 fps.
const START_GATE_MAX_VIDEO_DROPPED: u64 = 1800;

/// Media time of video examined for captions before a route that found none
/// declares `CLOSED-CAPTIONS=NONE`: 10 s.
const CAPTION_SCAN_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// Cursor items one segmenter pump processes before it yields: 512.
pub(crate) const PUMP_BATCH_ITEMS: usize = 512;

/// Segments the pending-publish queue holds behind a stalled DVR pin before it
/// force-expires the pin: 8.
pub(crate) const PUBLISH_QUEUE_MAX_SEGMENTS: usize = 8;

/// How long a pending-publish queue waits on a stalled DVR pin before it
/// force-expires it: 30 s.
pub(crate) const PUBLISH_QUEUE_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Leader segment durations a program segmenter remembers to size gap
/// placeholders: 512.
const LEADER_DURATION_HISTORY: usize = 512;

/// Samples one track may hold un-cut while waiting for a sync sample: 7200,
/// 60 s of an anchor at 120 frames a second.
const PENDING_MAX_SAMPLES: usize = 7200;

/// Coded bytes one track may hold un-cut while waiting for a sync sample:
/// 512 MiB.
const PENDING_MAX_BYTES: usize = 512 * 1024 * 1024;

const fn non_zero(n: usize) -> std::num::NonZeroUsize {
    match std::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => std::num::NonZeroUsize::MIN,
    }
}

/// The largest PCR gap a TS-HLS segment fills with PCR-only packets: 10 s; a
/// larger gap is marked discontinuous and reported.
const TS_MAX_PCR_FILL: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a TS-HLS cut waits for lagging audio, in further video: the
/// origin's own default.
const TS_CATCH_UP_HOLD: std::time::Duration = std::time::Duration::from_secs(1);

/// The un-cut bounds of every segmenter this server builds.
pub(crate) const PENDING_LIMITS: transmux::segmenter::PendingLimits =
    transmux::segmenter::PendingLimits {
        max_samples: non_zero(PENDING_MAX_SAMPLES),
        max_bytes: non_zero(PENDING_MAX_BYTES),
    };

/// The pending-publish queue bounds of every segmenter and follower.
pub(crate) const PUBLISH_QUEUE_LIMITS: media_plane::publish_queue::PublishQueueLimits =
    media_plane::publish_queue::PublishQueueLimits {
        max_queued_segments: PUBLISH_QUEUE_MAX_SEGMENTS,
        max_wait: PUBLISH_QUEUE_MAX_WAIT,
    };

/// The bounds of every program segmenter this server runs.
pub(crate) const SEGMENTER_LIMITS: media_plane::segmenter::program::SegmenterLimits =
    media_plane::segmenter::program::SegmenterLimits {
        idr_hold_max_bytes: IDR_HOLD_MAX_BYTES,
        start_gate_max_video_dropped: START_GATE_MAX_VIDEO_DROPPED,
        caption_scan_window: CAPTION_SCAN_WINDOW,
        pump_batch_items: match std::num::NonZeroUsize::new(PUMP_BATCH_ITEMS) {
            Some(n) => n,
            None => std::num::NonZeroUsize::MIN,
        },
        publish: PUBLISH_QUEUE_LIMITS,
        pending: PENDING_LIMITS,
        ts_max_pcr_fill: TS_MAX_PCR_FILL,
        ts_catch_up_hold: TS_CATCH_UP_HOLD,
        trunk: super::BASE_TRUNK_LIMITS,
        leader_duration_history: LEADER_DURATION_HISTORY,
    };

impl RouteHandle {
    /// Builds the segmenter configuration this route uses: target durations, container and all caller-owned bounds.
    pub fn segmenter_config(&self) -> SegmenterConfig {
        SegmenterConfig::new(
            SEGMENTER_LIMITS,
            SegmenterTargets {
                target_duration: self.target_duration(),
                part_target: self.part_target(),
                window_segments_cap: self.window_segments_cap(),
                ts_idr_fallback: self.ts_idr_fallback().for_segmenter(),
                timeline_jump: Some(crate::client_defaults::TIMELINE_JUMP),
            },
        )
        .with_container(self.container())
        .with_ts_cut_policy(self.ts_cut_policy())
        .with_route_name(self.name().to_string())
        .with_audio_rendition_sources(self.audio_rendition_sources().to_vec())
        .with_audio_profiles(self.audio_profiles_for_segmenter())
        .with_subtitles(self.subtitles_enabled())
        .with_trunk_config(*self.trunk_config())
    }
}

/// Applies a batch of segmenter events to the route's published programme state.
pub fn apply_segmenter_events(
    route: &RouteHandle,
    program: ProgramId,
    events: Vec<SegmenterEvent>,
) {
    for e in events {
        match e {
            SegmenterEvent::TrackSpecs(specs) => route.set_track_specs(program, specs),
            SegmenterEvent::TracksActive(active) => route.set_tracks_active(program, active),
            SegmenterEvent::BeginTrackSpecs {
                first_segment,
                specs,
            } => route.begin_track_specs(program, specs, first_segment),
            SegmenterEvent::Init(bytes) => route.set_init(program, bytes),
            SegmenterEvent::InitFrom {
                init,
                first_segment,
            } => route.set_init_from(program, init, first_segment),
            SegmenterEvent::PartTarget(part_target) => {
                route.set_part_target_ms(program, part_target);
            }
            SegmenterEvent::ClosedCaptions {
                detected,
                languages,
            } => {
                route.note_closed_caption_languages(program, languages);
                route.note_closed_captions(program, detected);
            }
            SegmenterEvent::TsIdrMissing(status) if route.note_ts_idr_missing(status) => {
                metrics::counter!(
                    crate::prometheus::TS_HLS_NON_IDR_TOTAL,
                    "route" => route.name().to_string(),
                    "mode" => status.name()
                )
                .increment(1);
            }
            SegmenterEvent::OutputFailed(rejection) => {
                let _ = route.fail_output_message(rejection.message());
            }
            _ => {}
        }
    }
}

impl SiblingTrunks for &RouteHandle {
    fn build_audio_followers(
        &self,
        trunk: &Trunk,
        mapped: &[(usize, transmux::pipeline::TrackSpec)],
        target_duration: std::time::Duration,
        part_target: std::time::Duration,
    ) -> Vec<media_plane::segmenter::audio::AudioFollower> {
        (**self).build_audio_followers(trunk, mapped, target_duration, part_target)
    }
    fn build_subtitle_followers(
        &self,
        trunk: &Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
    ) -> Vec<media_plane::segmenter::subtitle::SubtitleFollower> {
        (**self).build_subtitle_followers(trunk, tracks)
    }
}

fn apply_audio_part_targets(segmenter: &mut ProgramSegmenter, route: &RouteHandle, trunk: &Trunk) {
    let servings = route.audio_servings_for_trunk(trunk);
    for follower in segmenter.followers.iter_mut() {
        let Some(part_target) = follower.take_part_target() else {
            continue;
        };
        if let Some(serving) = follower.rendition().and_then(|r| servings.get(r)) {
            serving.origin.set_part_target(part_target);
        }
    }
}

/// Pumps one programme segmenter once and reports how many parts and segments it published.
pub fn pump_segmenter(
    segmenter: &mut ProgramSegmenter,
    program: ProgramId,
    trunk: &Trunk,
    route: &RouteHandle,
) -> (usize, usize) {
    let mut events: Vec<SegmenterEvent> = Vec::new();
    let counts = segmenter.pump(program, trunk, &mut events, route);
    apply_audio_part_targets(segmenter, route, trunk);
    apply_segmenter_events(route, program, events);
    counts
}

/// Builds segmenters for newly admitted programmes and pumps every existing one; returns whether any programme remains backlogged.
pub fn drive_program_segmenters<S: IngestSession>(
    driver: &IngestDriver<S>,
    route_handle: &RouteHandle,
    segmenters: &mut HashMap<ProgramId, ProgramSegmenter>,
) -> bool {
    let config = route_handle.segmenter_config();
    for program in driver.programs() {
        if segmenters.contains_key(&program) {
            continue;
        }
        let Some(trunk) = driver.trunk(program) else {
            continue;
        };
        let (segmenter, ctor_events) =
            ProgramSegmenter::try_new_with_siblings(trunk, config.clone(), route_handle);
        apply_segmenter_events(route_handle, program, ctor_events);
        let Some(mut segmenter) = segmenter else {
            continue;
        };
        segmenter.continue_after_reconnect(
            route_handle
                .epoch(program)
                .map(|e| std::time::Duration::from_nanos(e.media_start_ns))
                .unwrap_or(std::time::Duration::ZERO),
        );
        let mut init_events = Vec::new();
        // set track specs
        init_events.push(SegmenterEvent::TrackSpecs(
            segmenter.published_tracks.to_vec(),
        ));
        if let Some(init) = segmenter.init_segment() {
            init_events.push(SegmenterEvent::Init(init));
        }
        apply_segmenter_events(route_handle, program, init_events);
        segmenters.insert(program, segmenter);
    }

    let mut parts_total = 0usize;
    let mut segments_total = 0usize;
    for (&program, segmenter) in segmenters.iter_mut() {
        let Some(trunk) = driver.trunk(program) else {
            continue;
        };
        let mut events: Vec<SegmenterEvent> = Vec::new();
        let (parts, segments) = segmenter.pump_batch(program, trunk, &mut events, route_handle);
        parts_total += parts;
        segments_total += segments;
        apply_audio_part_targets(segmenter, route_handle, trunk);
        apply_segmenter_events(route_handle, program, events);
    }

    let more = segmenters.values().any(|s| s.backlogged);
    if !more && !driver.health().is_running() {
        for segmenter in segmenters.values_mut() {
            let (parts, segments) = segmenter.flush();
            parts_total += parts;
            segments_total += segments;
        }
    }

    if parts_total > 0 {
        metrics::counter!(
            crate::prometheus::PARTS_PRODUCED_TOTAL,
            "route" => route_handle.name().to_string(),
        )
        .increment(parts_total as u64);
    }
    if segments_total > 0 {
        metrics::counter!(
            crate::prometheus::SEGMENTS_PRODUCED_TOTAL,
            "route" => route_handle.name().to_string(),
        )
        .increment(segments_total as u64);
    }
    more
}
