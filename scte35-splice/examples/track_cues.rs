//! Follow `splice_insert()` cues the way a monitor does: which breaks are
//! open, whether an "out" repeats, whether a cancel closed something, and
//! whether a cue's splice time is still ahead of the stream's clock.
//!
//! Run with: `cargo run -p scte35-splice --example track_cues`

use std::num::NonZeroUsize;

use broadcast_common::clock33::Clock33;
use broadcast_core::{Parse, Serialize};
use scte35_splice::commands::{AnyCommand, ProgramSplice, SpliceInsert, SpliceMode};
use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
use scte35_splice::time::SpliceTime;
use scte35_splice::{
    CueTiming, SpliceInfoSection, SpliceTracker, TrackerLimits, classify_cue_timing,
};

fn section(insert: SpliceInsert) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let section = SpliceInfoSection::new_clear(
        AnyCommand::SpliceInsert(insert),
        SpliceDescriptorLoop::new(&[]),
    );
    Ok(section.try_to_bytes()?)
}

fn at(event_id: u32, out: bool, pts: u64) -> Result<SpliceInsert, Box<dyn std::error::Error>> {
    Ok(SpliceInsert {
        splice_event_id: event_id,
        out_of_network_indicator: out,
        mode: SpliceMode::Program(ProgramSplice::At(SpliceTime::at(Clock33::try_new(pts)?))),
        ..Default::default()
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut tracker = SpliceTracker::new(
        TrackerLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_open_events(NonZeroUsize::new(16).ok_or("zero")?),
    );
    let now_pts = 1_000_000;

    let cues = [
        section(at(7, true, 1_900_000)?)?,
        section(at(8, true, 500_000)?)?,
        section(SpliceInsert::cancel(8))?,
        section(at(7, false, 4_600_000)?)?,
    ];
    for raw in &cues {
        let parsed = SpliceInfoSection::parse(raw)?;
        match tracker.observe_section(&parsed, raw) {
            Ok(observation) => {
                let timing: CueTiming = classify_cue_timing(&observation.event.times, now_pts);
                println!(
                    "event {} {} at {:?}: {timing}, duplicate out {}",
                    observation.event_id,
                    observation.event.kind(),
                    observation.event.times,
                    observation.duplicate_open,
                );
            }
            Err(no_cue) => println!("not observed: {no_cue:?}"),
        }
        println!(
            "  open events: {:?}",
            tracker.open_events().collect::<Vec<_>>()
        );
    }
    assert_eq!(tracker.open_count(), 0);
    Ok(())
}
