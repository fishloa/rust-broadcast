//! Drives every programme's [`ProgramSegmenter`] for one ingest driver.
//!
//! The loop is shared by every host that segments an [`IngestDriver`]'s
//! programmes: it builds a segmenter the first time a programme has a trunk,
//! pumps every existing one, flushes at the end, and hands what happened back
//! through [`SegmenterHost`].

use std::collections::HashMap;
use std::time::Duration;

use broadcast_core::stage;

use crate::ingress::{IngestDriver, IngestSession, ProgramId};
use crate::trunk::Trunk;

use super::{ProgramSegmenter, SegmenterConfig, SegmenterEvent, SiblingTrunks};

/// What the programme segmenter loop tells its host: the events of a
/// programme, the part target of an audio follower's rendition, and where a
/// programme's media starts after a reconnect.
pub trait SegmenterHost: SiblingTrunks {
    /// Applies the events of `program`, in the order they were produced.
    fn segmenter_events(&self, program: ProgramId, events: Vec<SegmenterEvent>);
    /// Sets the part target advertised by audio rendition `rendition` of
    /// `trunk`. A host without such a rendition ignores it.
    fn set_audio_part_target(&self, trunk: &Trunk, rendition: usize, part_target: Duration);
    /// Where `program`'s media starts after a reconnect; zero on a first run.
    fn reconnect_media_start(&self, program: ProgramId) -> Duration;
}

fn apply_audio_part_targets(
    segmenter: &mut ProgramSegmenter,
    host: &dyn SegmenterHost,
    trunk: &Trunk,
) {
    for follower in segmenter.followers.iter_mut() {
        let Some(part_target) = follower.take_part_target() else {
            continue;
        };
        if let Some(rendition) = follower.rendition() {
            host.set_audio_part_target(trunk, rendition, part_target);
        }
    }
}

/// Pumps one programme segmenter once and reports how many parts and segments
/// it published.
pub fn pump_segmenter(
    segmenter: &mut ProgramSegmenter,
    program: ProgramId,
    trunk: &Trunk,
    host: &dyn SegmenterHost,
    now: stage::Instant,
) -> (usize, usize) {
    let mut events: Vec<SegmenterEvent> = Vec::new();
    let counts = segmenter.pump(program, trunk, &mut events, host, now);
    apply_audio_part_targets(segmenter, host, trunk);
    host.segmenter_events(program, events);
    counts
}

/// Builds segmenters for newly admitted programmes and pumps every existing
/// one. Returns the parts and segments produced by this call and whether any
/// programme remains backlogged.
pub fn drive_program_segmenters<S: IngestSession>(
    driver: &IngestDriver<S>,
    host: &dyn SegmenterHost,
    config: &SegmenterConfig,
    segmenters: &mut HashMap<ProgramId, ProgramSegmenter>,
) -> (usize, usize, bool) {
    for program in driver.programs() {
        if segmenters.contains_key(&program) {
            continue;
        }
        let Some(trunk) = driver.trunk(program) else {
            continue;
        };
        let (segmenter, ctor_events) =
            ProgramSegmenter::try_new_with_siblings(trunk, config.clone(), host, driver.now());
        host.segmenter_events(program, ctor_events);
        let Some(mut segmenter) = segmenter else {
            continue;
        };
        segmenter.continue_after_reconnect(host.reconnect_media_start(program));
        let mut init_events = Vec::new();
        init_events.push(SegmenterEvent::TrackSpecs(
            segmenter.published_tracks.to_vec(),
        ));
        if let Some(init) = segmenter.init_segment() {
            init_events.push(SegmenterEvent::Init(init));
        }
        host.segmenter_events(program, init_events);
        segmenters.insert(program, segmenter);
    }

    let mut parts_total = 0usize;
    let mut segments_total = 0usize;
    for (&program, segmenter) in segmenters.iter_mut() {
        let Some(trunk) = driver.trunk(program) else {
            continue;
        };
        let mut events: Vec<SegmenterEvent> = Vec::new();
        let (parts, segments) =
            segmenter.pump_batch(program, trunk, &mut events, host, driver.now());
        parts_total += parts;
        segments_total += segments;
        apply_audio_part_targets(segmenter, host, trunk);
        host.segmenter_events(program, events);
    }

    let more = segmenters.values().any(|s| s.backlogged);
    if !more && !driver.health().is_running() {
        for segmenter in segmenters.values_mut() {
            let (parts, segments) = segmenter.flush(driver.now());
            parts_total += parts;
            segments_total += segments;
        }
    }

    (parts_total, segments_total, more)
}

/// Segments what is left in `trunk` and closes `segmenter`, for a programme
/// the driver no longer holds. Returns the parts and segments it published.
pub fn finish_segmenter(
    mut segmenter: ProgramSegmenter,
    program: ProgramId,
    trunk: &Trunk,
    host: &dyn SegmenterHost,
    now: stage::Instant,
) -> (usize, usize) {
    let pumped = pump_segmenter(&mut segmenter, program, trunk, host, now);
    let flushed = segmenter.flush(now);
    (
        pumped.0.saturating_add(flushed.0),
        pumped.1.saturating_add(flushed.1),
    )
}
