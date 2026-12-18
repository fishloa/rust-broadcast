//! #5022: seeded multi-timeline streams through `TsMuxStage`. Every stream
//! of 2 to 6 timelines joined by full-stream `Discontinuity`s (forward and
//! backward jumps, one below the first origin, one of an hour or more,
//! back-to-back breaks, stalls, a PCR PID change, SCTE-35 cues) must come out
//! as a transport stream that keeps the continuity, PCR, PSI-repetition and
//! PTS invariants across every seam, with every unit delivered and nothing
//! reported as damage.
#![cfg(feature = "std")]

use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use test_harness::ts_timeline::{Tracks, check, stream};
use transmux::mux_stage::MuxOutput;
use transmux::{DEFAULT_PSI_INTERVAL, TsMuxStage};

/// Streams generated, one per seed.
const SEEDS: u64 = 200;
/// The PCR fill bound: longer than any generated stall, so no gap is left.
const MAX_PCR_FILL: Duration = Duration::from_secs(10);

/// A real `splice_null` cue.
fn splice_null() -> Vec<u8> {
    let section = scte35_splice::SpliceInfoSection::new_clear(
        scte35_splice::commands::AnyCommand::SpliceNull(scte35_splice::commands::SpliceNull),
        scte35_splice::descriptor_loop::SpliceDescriptorLoop::new(&[]),
    );
    broadcast_core::Serialize::try_to_bytes(&section).expect("a splice_null section")
}

/// `seed`'s stream through a fresh `TsMuxStage`: the first broken invariant,
/// or `Ok`.
fn run(seed: u64, tracks: &Tracks) -> Result<(), String> {
    let generated = stream(seed, tracks, true);
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    let mut bytes = Vec::new();
    for input in generated.inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).map_err(|e| format!("feed: {e}"))?;
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).map_err(|e| format!("finish: {e}"))?;
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    if let Some(damage) = stage.take_damage() {
        return Err(format!("damage: {}", damage.what()));
    }
    let psi_ms = u64::try_from(DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    let units = check(&bytes, psi_ms)?;
    if units != generated.units {
        return Err(format!("{units} units delivered of {}", generated.units));
    }
    Ok(())
}

#[test]
fn every_seeded_multi_timeline_stream_keeps_the_ts_invariants() {
    let tracks = Tracks::from_fixture(splice_null());
    for seed in 0..SEEDS {
        if let Err(violation) = run(seed, &tracks) {
            let generated = stream(seed, &tracks, true);
            panic!(
                "seed {seed} (bases {:?} ms, PCR PID change {}): {violation}",
                generated.bases_ms, generated.pcr_pid_change
            );
        }
    }
}

