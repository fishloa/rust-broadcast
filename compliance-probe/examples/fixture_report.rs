//! Run the probe over a committed real-capture fixture and print a headline
//! report, cross-checked against the same fixture's already-known-good
//! `dvb-conformance` numbers.
//!
//! Run with: `cargo run -p compliance-probe --example fixture_report`
//!
//! # Why 40 µs per packet, and why that choice is not arbitrary
//!
//! A file has no arrival timing of its own, so replaying one requires
//! *assuming* a bitrate — and per the crate docs' "The clock you feed is part
//! of the measurement", that assumption changes the answer for every
//! timeout-based indicator. 40 µs per 188-byte packet is ~37.6 Mbit/s, a full
//! DVB multiplex rate. `tests/wasm_analyzer_equivalence.rs` measures the
//! sensitivity directly: this fixture reports a stable 876 events anywhere
//! from ~100 µs/packet up to ~1.5 ms/packet, so 40 µs sits on that plateau
//! rather than near a boundary where the number would move.

use std::time::Duration;

use compliance_probe::Probe;
use mpeg_ts::reader::PacketReader;

/// Bytes one read asks the source for: this program's trade between syscall
/// cost and memory.
const READ_CHUNK_LEN: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1 << 20) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride:
/// this program's choice of how a capture is framed.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

/// Assumed inter-packet arrival interval. See this example's module docs for
/// why this specific value, and why the choice matters at all.
const INTER_PACKET_MICROS: u64 = 40;

/// Bound on the probe's wire-keyed tables: this program's choice.
const PROBE_SI_KEYS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1024) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

fn main() {
    // Fixtures live in the workspace-shared `fixtures/` tree, not under a
    // sibling crate — see `dvb-conformance/examples/monitor_stream.rs` for
    // the same pattern this example mirrors.
    let path = test_fixtures::path("ts/m6-single.ts");
    let file = std::fs::File::open(&path).unwrap_or_else(|e| {
        panic!(
            "committed fixture {} could not be read: {e}",
            path.display()
        )
    });

    let mut probe = Probe::new(
        PROBE_SI_KEYS,
        compliance_probe::PcrLimits::for_profile(broadcast_core::Profile::Headend)
            .with_discontinuity_guard(core::time::Duration::from_secs(10))
            .with_ewma_alpha(0.1),
    );
    for (i, packet) in PacketReader::new(file, READ_CHUNK_LEN, RESYNC).enumerate() {
        let packet = packet.unwrap_or_else(|e| panic!("fixture read failed: {e}"));
        let t = Duration::from_micros(i as u64 * INTER_PACKET_MICROS);
        probe.feed_ts_packet(&packet, t);
    }

    let stats = probe.conformance_stats();
    println!("packets analysed : {}", stats.packets);
    println!("in sync          : {}", stats.in_sync);
    println!("TR 101 290 events: {}", stats.events);
    println!(
        "(assumed arrival : {INTER_PACKET_MICROS} us/packet -- the clock is an \
         input to this result, not bookkeeping; see the module docs)"
    );
}
