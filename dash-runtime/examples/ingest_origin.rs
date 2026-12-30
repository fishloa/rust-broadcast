//! DASH-IF ingest classification and the live-origin MPD renderer, with no I/O.
//!
//! Run with: `cargo run -p dash-runtime --example ingest_origin`

use std::num::NonZeroUsize;
use std::time::Duration;

use dash_runtime::ingest::{IngestMethod, IngestState, RequestMeta, classify};
use dash_runtime::server::{
    DashFlavour, DashState, FIRST_SEGMENT_NUMBER, PeriodCursor, PresentationEpoch, render_mpd_at,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = RequestMeta::new(IngestMethod::Post, "/asset/index.mpd");
    let kind = classify(&request, None);
    println!("ingest request classified as {kind:?}");

    let mut state = IngestState::new();
    state.on_header("v1");
    let disposition = state.on_segment("v1", Some(FIRST_SEGMENT_NUMBER), None)?;
    println!("first segment disposition: {disposition}");

    let origin = jiff::Timestamp::from_second(1_767_225_600)?;
    let epoch = PresentationEpoch::first(origin);
    let dash = DashState::new(
        NonZeroUsize::new(8).expect("non-zero window"),
        epoch,
        PeriodCursor::default(),
        0,
        &[],
    );
    let limits = broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000);
    let mpd = render_mpd_at(
        "example",
        &dash,
        &[],
        origin,
        origin,
        Duration::from_secs(2),
        Duration::from_millis(500),
        Duration::from_secs(4),
        DashFlavour::Standard,
        None,
        &limits,
    );
    println!(
        "origin MPD: {} bytes",
        mpd.expect("renderable").map_or(0, |m| m.len())
    );
    dash.set_track_specs(Vec::new());
    Ok(())
}
