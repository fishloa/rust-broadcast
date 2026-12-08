//! Regenerates the committed PAFF fixtures under `fixtures/video/paff/`.
//!
//! `cargo run -p transmux --example regen_paff_fixtures -- --write`
//!
//! Without `--write` it only prints the SHA-256 of what it would emit, so a
//! checkout can be compared against `fixtures/video/paff/PROVENANCE.md`
//! without touching the tree. The generator is the same spec-built I_PCM
//! H.264 writer the tests use (`tests/it/support/paff_gen.rs`); it lives here,
//! not behind `#[ignore]` in a test, so no `cargo test` invocation can rewrite
//! a committed fixture from the code under test.

#[path = "../tests/it/support/bit_writer.rs"]
mod bit_writer;
#[path = "../tests/it/support/paff_gen.rs"]
mod paff_gen;

use std::path::Path;
use transmux::{DemuxEvent, StreamingTsDemux};

/// This program's Transport Stream bounds: no PES ceiling, 4 MiB of probe
/// backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed,
/// 1 MiB of degraded-event reports, 512 programmes, 2048 elementary PIDs and
/// 64 MiB of PES bytes held across PIDs.
const TS_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

const FRAMES: usize = 12;

fn main() {
    let write = std::env::args().skip(1).any(|a| a == "--write");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/video/paff")
        .canonicalize()
        .unwrap_or_else(|e| panic!("fixtures/video/paff: {e}"));
    for (name, g) in [
        (
            "paff-tff-12f-64x64",
            paff_gen::generate(FRAMES, 64, 64, false),
        ),
        (
            "paff-bff-12f-64x64",
            paff_gen::generate(FRAMES, 64, 64, true),
        ),
    ] {
        let rewrapped = paff_gen::ts_from_aus(&g.aus);
        let want = timestamps(&g.ts);
        let got = timestamps(&rewrapped);
        assert_eq!(got, want, "{name}: the AUs re-wrapped carry the same clock");
        println!(
            "{name}: {} B elementary stream, {} field AUs",
            g.es.len(),
            g.aus.len()
        );
        for (ext, bytes) in [("ts", &g.ts), ("yuv", &g.yuv)] {
            println!("{name}.{ext} sha256 {}", digest(bytes));
            if write {
                let path = dir.join(format!("{name}.{ext}"));
                std::fs::write(&path, bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            }
        }
    }
    if !write {
        println!("(dry run; pass --write to rewrite the fixtures)");
    }
}

fn timestamps(ts: &[u8]) -> Vec<(Option<i64>, Option<i64>)> {
    let mut demux = StreamingTsDemux::new(TS_LIMITS);
    demux.feed(ts).expect("demux generated TS");
    demux.finish().expect("finish generated TS");
    let mut out = Vec::new();
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Sample { sample, .. } = event {
            out.push((
                sample.timing.and_then(|t| t.dts()),
                sample.timing.and_then(|t| t.pts()),
            ));
        }
    }
    out
}

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    broadcast_common::hex::hex_encode(&Sha256::digest(bytes))
}
