//! Parse a dynamic MPD, simulate a clock and print the live edge: the
//! availability window, the segment to join and when the next one appears.
//!
//! The clock is an argument: `--utc` takes an `xs:dateTime`, default is the
//! MPD's own `publishTime`. A real client feeds a `UtcClock` anchored by
//! `UTCTiming` here; this example shows the arithmetic only.
//!
//! # Usage
//!
//! ```bash
//! cargo run -p dash-runtime --example live_window
//! cargo run -p dash-runtime --example live_window -- --mpd fixtures/dash/live-timeline/live.mpd --utc 2026-10-26T09:18:40Z
//! ```

use std::path::PathBuf;
use std::time::Duration;

use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::ParseWith;
use broadcast_dash::xs_datetime::parse_xs_datetime;
use broadcast_dash::{Mpd, PresentationType};
use broadcast_net::abr::Policy;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::select;
use dash_runtime::timing::live_edge::{join_index, newest_complete, presentation_delay, window};

const DEFAULT_MPD: &str = "../fixtures/dash/live-number/live.mpd";
const FALLBACK_SEGMENT: Duration = Duration::from_secs(2);

/// A whole MPD, bounded by the ceiling the MPD parser itself accepts.
const MPD_BYTES: u64 = 4 << 20;
const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(MPD_BYTES as usize)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_MPD);
    let mut utc_arg: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--mpd" => path = it.next().ok_or("--mpd needs a path")?.into(),
            "--utc" => utc_arg = Some(it.next().ok_or("--utc needs an xs:dateTime")?),
            other => {
                return Err(
                    format!("unknown argument {other} (use --mpd PATH, --utc TIME)").into(),
                );
            }
        }
    }
    let mpd = Mpd::parse_with(&read_file_bounded(&path, MPD_LIMIT)?, &mpd_limits())?;
    if mpd.kind != PresentationType::Dynamic {
        return Err("this example needs a dynamic MPD".into());
    }
    let now = match utc_arg {
        Some(t) => parse_xs_datetime(&t)?.unix,
        None => mpd.publish_time.ok_or("no publishTime; pass --utc")?,
    };
    let sel = select(&mpd, 0, &Policy::default(), None);
    let max_segment = mpd.max_segment_duration.unwrap_or(FALLBACK_SEGMENT);
    let tsb = mpd.time_shift_buffer_depth;
    let delay = presentation_delay(mpd.suggested_presentation_delay, max_segment, tsb, None);
    println!(
        "clock {}, presentation delay {:.3}s (suggested {:?})",
        now,
        delay.as_secs_f64(),
        mpd.suggested_presentation_delay
            .map(|d: Duration| d.as_secs_f64())
    );
    for (label, rep) in [
        ("video", sel.chosen_variant.map(|i| sel.variants[i])),
        ("audio", sel.chosen_audio),
    ] {
        let Some(at) = rep else { continue };
        let planned = plan_representation(&mpd, at, &PlanOptions::new(ADDRESS_BOUNDS))?;
        let plan = &planned.plan;
        match window(plan, now) {
            None => println!("{label}: no segment obtainable yet"),
            Some(w) => {
                let show = |i: u64| {
                    plan.get(i)
                        .ok()
                        .flatten()
                        .map(|s| format!("#{} {}", s.number, s.reference))
                        .unwrap_or_default()
                };
                println!(
                    "{label}: window oldest {} .. newest {}",
                    show(w.oldest),
                    show(w.newest)
                );
                if let Some(j) = join_index(plan, now, delay) {
                    println!("{label}: join at {}", show(j));
                }
            }
        }
        let next = newest_complete(plan, now).map_or(0, |n| n + 1);
        if let Some(seg) = plan.get(next).ok().flatten() {
            let wait = seg
                .available_from
                .map(|f| f.duration_since(now))
                .unwrap_or(jiff::SignedDuration::ZERO);
            println!(
                "{label}: next segment #{} in {:.3}s",
                seg.number,
                wait.as_micros() as f64 / 1e6
            );
        }
    }
    Ok(())
}

const ADDRESS_BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);
