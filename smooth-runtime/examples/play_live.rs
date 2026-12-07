//! Turn a static fixture into a live presentation (`IsLive` plus a DVR window) and
//! show where a live join starts: which fragments the engine asks for first, and
//! how far behind the newest one it begins.
//!
//! # Usage
//!
//! ```bash
//! cargo run -p smooth-runtime --example play_live
//! cargo run -p smooth-runtime --example play_live -- --look-ahead 0
//! ```

use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::stage::Instant;
use smooth_runtime::{
    Action, FetchFailure, Output, SmoothClient, SmoothClientConfig, SmoothTuning,
};

/// The example's microsecond clock as the client's `now`.
fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

const FIXTURE_DIR: &str = "../fixtures/smooth/av";
const ORIGIN: &str = "http://origin.test/";
const STATIC_ATTRS: &str = "Duration=\"30415941\"";
const LIVE_ATTRS: &str = "Duration=\"30415941\" IsLive=\"TRUE\" DVRWindowLength=\"20000000\"";
const DEFAULT_LOOK_AHEAD: usize = 2;
const RUN_US: u64 = 10_000_000;
/// A whole Smooth client Manifest: the ceiling the XML reader accepts for any
/// manifest this crate parses.
const MANIFEST_LIMIT: Limit = Limit::new("Smooth manifest", 4 * 1024 * 1024);

/// One media fragment. The manifest is the real bound; this ceiling only stops
/// a runaway read of an origin that lies.
const FRAGMENT_LIMIT: Limit = Limit::new("Smooth fragment", 64 << 20);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut look_ahead = DEFAULT_LOOK_AHEAD;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match (flag.as_str(), args.next()) {
            ("--look-ahead", Some(value)) => look_ahead = value.parse()?,
            _ => return Err(format!("usage: play_live [--look-ahead <n>] (got {flag})").into()),
        }
    }

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR);
    let manifest = read_file_bounded_string(&dir.join("Manifest"), MANIFEST_LIMIT)?
        .replace(STATIC_ATTRS, LIVE_ATTRS);
    let config = SmoothClientConfig::new(
        format!("{ORIGIN}Manifest"),
        isobmff_limits(),
        (tuning()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
    .with_live_join_fragments(look_ahead);
    let mut client = SmoothClient::new(config);
    let mut requested = Vec::new();
    let mut now_us = 0u64;
    while now_us < RUN_US {
        while let Some(action) = client.poll(now(now_us)) {
            match action {
                Action::FetchManifest { id, .. } => {
                    client.on_manifest(id, manifest.as_bytes(), now(now_us))
                }
                Action::FetchFragment { id, url, start, .. } => {
                    requested.push(format!("{} (start {start})", url.path()));
                    let relative = url
                        .path()
                        .trim_start_matches('/')
                        .replace("%28", "(")
                        .replace("%29", ")");
                    match read_file_bounded(&dir.join(relative), FRAGMENT_LIMIT) {
                        Ok(body) => client.on_fragment(id, &body, now(now_us)),
                        Err(_) => client.on_failure(
                            id,
                            FetchFailure {
                                status: Some(http::StatusCode::NOT_FOUND),
                            },
                            now(now_us),
                        ),
                    }
                }
                _ => {}
            }
        }
        let mut retried = false;
        while let Some(output) = client.next_output() {
            match output {
                Output::Fatal(error) => return Err(error.into()),
                Output::Retry(retry) => {
                    client.retry(retry);
                    retried = true;
                }
                _ => {}
            }
        }
        if retried {
            continue;
        }
        match client
            .next_deadline()
            .map(broadcast_core::stage::Instant::as_micros)
        {
            Some(t) => now_us = now_us.max(t),
            None => break,
        }
    }
    for line in &requested {
        println!("{line}");
    }
    Ok(())
}

fn isobmff_limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(1 << 20)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 12)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 10)
        .with_max_top_level_boxes(1 << 16)
}

fn tuning() -> SmoothTuning {
    SmoothTuning::for_profile(broadcast_core::Profile::Headend)
        .with_manifest(
            broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
                .with_xml(
                    XmlLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_bytes(4 << 20)
                        .with_max_depth(32)
                        .with_max_elements(100_000)
                        .with_max_attribute_bytes(128 * 1024)
                        .with_max_attributes(256),
                )
                .with_max_chunk_run(100_000)
                .with_max_codec_private_data_hex_len(65_536),
        )
        .with_live_join_fragments(2)
        .with_max_fragment_failures(5)
        .with_max_manifest_failures(5)
        .with_max_refresh_misses(5)
        .with_max_held_bytes(32 << 20)
        .with_max_fragment_bytes(16 << 20)
        .with_max_plan_len(10_000)
        .with_refresh_min(std::time::Duration::from_millis(500))
        .with_refresh_max(std::time::Duration::from_secs(5))
}
