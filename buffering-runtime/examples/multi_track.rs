//! Audio + video through one controller: the lead is the MINIMUM over the
//! rendered tracks, not video alone.
//!
//! A TS mux sends video ~0.9 s ahead of play time and audio near real time.
//! Two controllers see the same data: one is told only the video position
//! (`on_media`, the old behaviour), the other gets both tracks
//! (`on_track_media`). Run: `cargo run -p buffering-runtime --example multi_track`.

use broadcast_core::stage::Instant;
use core::time::Duration;

use broadcast_common::clock33::Clock27;
use broadcast_common::clock33::{PCR_WRAP_27MHZ, pcr_split};
use buffering_runtime::{
    BufferController, ControllerConfig, Event, JitterConfig, PolicyConfig, micros_as_duration,
};

const STEP_US: u64 = 35_000;
const VIDEO_AHEAD_US: u64 = 900_000;
const TICKS_PER_US: u64 = 27;
const AUDIO: u32 = 1;
const VIDEO: u32 = 2;

fn pos(us: u64) -> Clock27 {
    let ticks = (us * TICKS_PER_US) % PCR_WRAP_27MHZ;
    let (base, ext) = pcr_split(ticks);
    Clock27::from_parts(base, ext).expect("split parts are on the clock")
}

fn started(c: &mut BufferController) -> bool {
    let mut hit = false;
    while let Some(ev) = c.poll_event() {
        hit |= matches!(ev, Event::StartPlaying { .. });
    }
    hit
}

fn controller_config() -> ControllerConfig {
    ControllerConfig::for_profile(broadcast_core::Profile::Headend)
        .with_jitter(JitterConfig::for_profile(broadcast_core::Profile::Server))
        .with_policy(PolicyConfig::for_profile(broadcast_core::Profile::Server))
        .with_starve_threshold(Duration::from_millis(20))
        .with_nodata_after(Duration::from_millis(200))
        .with_event_queue_cap(16)
        .with_max_tracks(16)
}

fn main() {
    let cfg = controller_config();
    let mut video_only = BufferController::new(cfg, None).expect("default config is valid");
    let mut per_track = BufferController::new(cfg, None).expect("default config is valid");
    let (mut vo, mut pt) = (None, None);
    video_only.on_media(Instant::ZERO, pos(0));
    per_track.register_track(AUDIO);
    per_track.register_track(VIDEO);
    per_track.on_track_media(Instant::ZERO, AUDIO, pos(0));
    per_track.on_track_media(Instant::ZERO, VIDEO, pos(0));
    let mut now = 0;
    while now < 5_000_000 && (vo.is_none() || pt.is_none()) {
        now += STEP_US;
        let at = micros_as_duration(now);
        video_only.on_media(Instant::after_epoch(at), pos(now + VIDEO_AHEAD_US));
        per_track.on_track_media(Instant::after_epoch(at), AUDIO, pos(now));
        per_track.on_track_media(Instant::after_epoch(at), VIDEO, pos(now + VIDEO_AHEAD_US));
        video_only.on_tick(Instant::after_epoch(at), None);
        per_track.on_tick(Instant::after_epoch(at), None);
        if vo.is_none() && started(&mut video_only) {
            vo = Some(now);
        }
        if pt.is_none() && started(&mut per_track) {
            pt = Some(now);
        }
    }
    println!(
        "start target {} ms; audio buffered when each controller said ready:",
        cfg.policy.initial.as_millis()
    );
    println!("  video only: {:?} ms", vo.map(|t| t / 1000));
    println!(
        "  per track : {:?} ms (limiting track {:?})",
        pt.map(|t| t / 1000),
        per_track.stats().limiting_track
    );
}
