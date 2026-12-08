#![no_main]

use libfuzzer_sys::fuzz_target;

// Fuzz `StreamingTsDemux` (transmux/src/ts_demux.rs) on raw arbitrary bytes
// (T5, test-integrity wave: +1361 lines of new TS parsing — `parse_pat`,
// `parse_pmt_section_header`, the PMT-diff state machine, the new CRC path —
// landed on this branch with zero fuzz coverage). `StreamingTsDemux::feed`
// takes untrusted transport-layer input (a live capture, a hostile stream)
// and must never panic on any byte sequence, however truncated, misaligned,
// or adversarial. Exercises the raw resync path: most chunks here will NOT
// start on a `0x47` sync byte, so this mostly drives the packet-boundary
// resync logic; see `transmux_ts_demux_packets.rs` for a variant that forces
// sync-byte alignment to reach the PAT/PMT/PES parsing paths behind it.
fuzz_target!(|data: &[u8]| {
    let Some((&mode, data)) = data.split_first() else {
        return;
    };
    let policy = if mode & 1 == 0 {
        transmux::UnitLossPolicy::Drop
    } else {
        transmux::UnitLossPolicy::DeliverFlagged
    };
    let mut d = transmux::StreamingTsDemux::new(
        transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_pes_unit_bytes(core::num::NonZeroUsize::new(1 << 20).unwrap())
            .with_max_probe_backlog_bytes(256 << 10)
            .with_max_probe_backlog_total_bytes(1 << 20)
            .with_max_unattributed_bytes(256 << 10)
            .with_max_degraded_events(1 << 20)
            .with_max_programs(512)
            .with_max_es_pids(2048)
            .with_max_pes_total_bytes(64 << 20)
            .with_damaged_units(transmux::UnitLossPolicy::Drop)
            .with_damaged_units(policy),
    );
    // A sample whose timing cannot be represented is a typed error, never a
    // panic: a fuzz round only has to survive it.
    let _ = d.feed(data);
    while d.poll_event().is_some() {}
    let _ = d.finish();
    while d.poll_event().is_some() {}
});
