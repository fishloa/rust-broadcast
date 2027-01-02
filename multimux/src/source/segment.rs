//! Thin glue over `media_plane::segmenter::program::ProgramSegmenter`.

use std::collections::HashMap;
use std::time::Duration;

use broadcast_core::stage;
use media_plane::ingress::{IngestDriver, IngestSession, ProgramId};
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterHost, SegmenterTargets,
    SiblingTrunks,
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
        now: stage::Instant,
    ) -> Vec<media_plane::segmenter::audio::AudioFollower> {
        // Delegate to split_audio's core builder (applies init to origin).
        crate::source::split_audio::build_core_followers(
            self,
            trunk,
            mapped,
            target_duration,
            part_target,
            now,
        )
    }

    fn build_subtitle_followers(
        &self,
        trunk: &Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
        now: stage::Instant,
    ) -> Vec<media_plane::segmenter::subtitle::SubtitleFollower> {
        crate::source::split_subtitle::build_followers(self, trunk, tracks, now)
    }
}

impl SegmenterHost for RouteHandle {
    fn segmenter_events(&self, program: ProgramId, events: Vec<SegmenterEvent>) {
        apply_segmenter_events(self, program, events);
    }

    fn set_audio_part_target(&self, trunk: &Trunk, rendition: usize, part_target: Duration) {
        let servings = self.audio_servings_for_trunk(trunk);
        if let Some(serving) = servings.get(rendition) {
            serving.origin.set_part_target(part_target);
        }
    }

    fn reconnect_media_start(&self, program: ProgramId) -> Duration {
        self.epoch(program)
            .map(|e| Duration::from_nanos(e.media_start_ns))
            .unwrap_or(Duration::ZERO)
    }
}

impl RouteHandle {
    /// Builds the segmenter configuration this route uses: target durations, container and all caller-owned bounds.
    pub fn segmenter_config(&self) -> SegmenterConfig {
        SegmenterConfig::new(
            media_plane::segmenter::program::SegmenterLimits::for_profile(
                broadcast_core::Profile::Server,
            )
            .with_anchor_wait(
                self.part_target()
                    .saturating_mul(crate::defaults::LL_HLS_ANCHOR_WAIT_PART_TARGETS),
            ),
            SegmenterTargets {
                target_duration: self.target_duration(),
                part_target: self.part_target(),
                window_segments_cap: self.window_segments_cap(),
                ts_idr_fallback: self.ts_idr_fallback().for_segmenter(),
                timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(
                    broadcast_core::Profile::Server,
                )),
            },
        )
        .with_container(self.container())
        .with_ts_cut_policy(self.ts_cut_policy())
        .with_route_name(self.name().to_string())
        .with_audio_rendition_sources(self.audio_rendition_sources().to_vec())
        .with_audio_profiles(self.audio_profiles_for_segmenter())
        .with_subtitles(self.subtitles_enabled())
        .with_trunk_config(*self.trunk_config())
        .with_live_multiplex(self.live_multiplex())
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
        now: stage::Instant,
    ) -> Vec<media_plane::segmenter::audio::AudioFollower> {
        (**self).build_audio_followers(trunk, mapped, target_duration, part_target, now)
    }
    fn build_subtitle_followers(
        &self,
        trunk: &Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
        now: stage::Instant,
    ) -> Vec<media_plane::segmenter::subtitle::SubtitleFollower> {
        (**self).build_subtitle_followers(trunk, tracks, now)
    }
}

/// Pumps one programme segmenter once and reports how many parts and segments it published.
pub fn pump_segmenter(
    segmenter: &mut ProgramSegmenter,
    program: ProgramId,
    trunk: &Trunk,
    route: &RouteHandle,
    now: broadcast_core::stage::Instant,
) -> (usize, usize) {
    media_plane::segmenter::program::pump_segmenter(segmenter, program, trunk, route, now)
}

/// Builds segmenters for newly admitted programmes and pumps every existing one; returns whether any programme remains backlogged.
pub fn drive_program_segmenters<S: IngestSession>(
    driver: &IngestDriver<S>,
    route_handle: &RouteHandle,
    segmenters: &mut HashMap<ProgramId, ProgramSegmenter>,
) -> bool {
    let config = route_handle.segmenter_config();
    let (parts, segments, more) = media_plane::segmenter::program::drive_program_segmenters(
        driver,
        route_handle,
        &config,
        segmenters,
    );
    count_produced(route_handle, parts, segments);
    more
}

/// Segments what is left in `trunk` and closes `segmenter`, for a programme
/// the driver no longer holds.
pub(crate) fn finish_segmenter(
    segmenter: ProgramSegmenter,
    program: ProgramId,
    trunk: &Trunk,
    route_handle: &RouteHandle,
    now: stage::Instant,
) {
    let (parts, segments) = media_plane::segmenter::program::finish_segmenter(
        segmenter,
        program,
        trunk,
        route_handle,
        now,
    );
    count_produced(route_handle, parts, segments);
}

fn count_produced(route_handle: &RouteHandle, parts_total: usize, segments_total: usize) {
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
}
