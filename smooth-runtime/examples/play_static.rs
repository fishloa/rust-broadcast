//! Play a static Smooth Streaming presentation from a directory on disk and print
//! the tracks and per-track sample counts, answering every request the engine
//! makes from the files next to the manifest.
//!
//! # Usage
//!
//! ```bash
//! cargo run -p smooth-runtime --example play_static
//! cargo run -p smooth-runtime --example play_static -- --dir ../fixtures/smooth/av
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::stage::Instant;
use smooth_runtime::{
    Action, FetchFailure, Output, SmoothClient, SmoothClientConfig, SmoothTuning,
};
use url::Url;

/// The example's microsecond clock as the client's `now`.
fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

const DEFAULT_DIR: &str = "../fixtures/smooth/av";
const ORIGIN: &str = "http://origin.test/";
const MANIFEST_FILE: &str = "Manifest";
/// A whole Smooth client Manifest: the ceiling the XML reader accepts for any
/// manifest this crate parses.
const MANIFEST_LIMIT: Limit = Limit::new("Smooth manifest", 4 * 1024 * 1024);

/// One media fragment. The manifest is the real bound; this ceiling only stops
/// a runaway read of an origin that lies.
const FRAGMENT_LIMIT: Limit = Limit::new("Smooth fragment", 64 << 20);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_DIR);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match (flag.as_str(), args.next()) {
            ("--dir", Some(value)) => dir = PathBuf::from(value),
            _ => {
                return Err(
                    format!("usage: play_static [--dir <fixture dir>] (got {flag})").into(),
                );
            }
        }
    }

    let config = SmoothClientConfig::new(
        format!("{ORIGIN}{MANIFEST_FILE}"),
        isobmff_limits(),
        tuning(),
    );
    assert_eq!(
        config.manifest_url,
        Url::parse(&format!("{ORIGIN}{MANIFEST_FILE}"))?,
        "the constructor carries the manifest URL"
    );
    let mut client = SmoothClient::new(config);
    let mut samples: BTreeMap<u32, usize> = BTreeMap::new();
    let mut now_us = 0u64;
    loop {
        while let Some(action) = client.poll(now(now_us)) {
            let (id, url, is_manifest) = match action {
                Action::FetchManifest { id, url } => (id, url, true),
                Action::FetchFragment { id, url, .. } => (id, url, false),
                _ => continue,
            };
            let relative = url
                .path()
                .trim_start_matches('/')
                .replace("%28", "(")
                .replace("%29", ")");
            let path = dir.join(relative);
            let body = if is_manifest {
                read_file_bounded(&path, MANIFEST_LIMIT).map_err(|_| ())
            } else {
                read_file_bounded(&path, FRAGMENT_LIMIT).map_err(|_| ())
            };
            match body {
                Ok(body) if is_manifest => client.on_manifest(id, &body, now(now_us)),
                Ok(body) => client.on_fragment(id, &body, now(now_us)),
                Err(()) => client.on_failure(
                    id,
                    FetchFailure {
                        status: Some(http::StatusCode::NOT_FOUND),
                    },
                    now(now_us),
                ),
            }
        }
        let mut retried = false;
        while let Some(output) = client.next_output() {
            match output {
                Output::Retry(retry) => {
                    client.retry(retry);
                    retried = true;
                }
                Output::Tracks(tracks) => {
                    for t in &tracks {
                        println!(
                            "track {} timescale {}",
                            t.track_id.value(),
                            t.timescale.get()
                        );
                    }
                }
                Output::Sample { track, .. } => *samples.entry(track.value()).or_default() += 1,
                Output::Fatal(error) => return Err(error.into()),
                _ => {}
            }
        }
        if client.is_ended() {
            break;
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
    for (track, count) in samples {
        println!("track {track}: {count} samples");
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
        .with_max_streams(32)
        .with_max_chunks(800_000)
        .with_refresh_min(std::time::Duration::from_millis(500))
        .with_refresh_max(std::time::Duration::from_secs(5))
}
