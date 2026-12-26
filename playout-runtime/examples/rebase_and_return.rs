//! Stitch an ad into a channel and come back: plan the join into the ad,
//! rebase the ad's own timestamps (including one that wraps past 2^33) onto
//! the channel timeline, ask which entry is on air, and emit the
//! `splice_insert()` that returns to the network at the end of the break.
//!
//! Run with: `cargo run -p playout-runtime --example rebase_and_return`

use std::time::Duration;

use broadcast_common::clock33::{Clock33, WRAP_33BIT};
use broadcast_core::{Serialize, timescale};
use playout_runtime::{
    BreakEdge, CodecConfigId, EntryKind, Schedule, ScheduleEntry, TransitionPlan,
    build_splice_insert, to_section,
};

const TICKS_PER_SECOND: u64 = 90_000;
const BREAK_START: u64 = 600 * TICKS_PER_SECOND;
const BREAK_END: u64 = BREAK_START + 30 * TICKS_PER_SECOND;
const AD_CLOCK_START: u64 = WRAP_33BIT - TICKS_PER_SECOND;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut schedule = Schedule::with_timescale(timescale!(90_000));
    for (id, kind, planned_start, source_start_pts, config) in [
        ("news", EntryKind::Programme, 0, 0, 1),
        ("ad", EntryKind::Ad, BREAK_START, AD_CLOCK_START, 1),
        ("news", EntryKind::Programme, BREAK_END, BREAK_START, 1),
    ] {
        schedule.push(ScheduleEntry {
            id: id.into(),
            kind,
            planned_start,
            source_start_pts,
            codec_config: CodecConfigId::new(config),
        })?;
    }
    let entries = schedule.entries();

    let into_ad = TransitionPlan::plan(&entries[0], &entries[1]);
    println!(
        "join at {} with rebase offset {}, discontinuity {}",
        into_ad.at_pts, into_ad.pts_rebase_offset, into_ad.discontinuity
    );
    let first = into_ad.rebase(AD_CLOCK_START).ok_or("out of range")?;
    let wrapped_raw = TICKS_PER_SECOND / 2;
    let after_wrap = into_ad
        .rebase_wrapped(wrapped_raw, AD_CLOCK_START)
        .ok_or("out of range")?;
    println!("ad PTS {AD_CLOCK_START} -> channel {first}");
    println!("ad PTS {wrapped_raw} (wrapped) -> channel {after_wrap}");
    assert_eq!(first, BREAK_START);
    assert_eq!(
        after_wrap,
        BREAK_START + TICKS_PER_SECOND + TICKS_PER_SECOND / 2
    );

    let on_air = schedule
        .active_at(BREAK_START + 10 * TICKS_PER_SECOND)
        .ok_or("nothing on air")?;
    println!(
        "on air ten seconds into the break: {} ({})",
        on_air.id, on_air.kind
    );

    let (point, insert) = build_splice_insert(
        BreakEdge::Return,
        7,
        Clock33::try_new(BREAK_END)?,
        &[Clock33::try_new(BREAK_END - 1_500)?],
        Duration::from_millis(50),
        None,
    )?;
    let bytes = to_section(insert).try_to_bytes()?;
    println!(
        "return splice_insert: {} bytes, snapped {} ticks {}",
        bytes.len(),
        point.delta_ticks,
        point.direction
    );
    Ok(())
}
