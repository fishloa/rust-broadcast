//! Caller-supplied cap on queued `InputDegraded` events (issue #1352).
//!
//! `StreamingTsDemux`'s event queue is only emptied by `poll_event()`; on a
//! lossy input a caller that never drains it grows memory linearly. The cap is
//! `TsDemuxLimits::max_degraded_events`, counts what it drops and never touches
//! any other event kind.
//!
//! Real fixture: `fixtures/ts/h264-aac.ts` with every 7th packet's sync byte
//! broken (about 14% loss), so the demuxer emits a real stream of `SyncLoss`
//! (and downstream `ContinuityGap`) degradations.

use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const PACKET: usize = 188;
const BREAK_EVERY: usize = 7;
const PROBE_BYTES: usize = 4 << 20;

fn lossy_input() -> Vec<u8> {
    let mut data = test_fixtures::read("ts/h264-aac.ts");
    for (i, pkt) in data.chunks_exact_mut(PACKET).enumerate() {
        if i % BREAK_EVERY == 3 {
            pkt[0] = 0x00;
        }
    }
    data
}

fn limits(max_degraded_events: usize) -> transmux::ts_demux::TsDemuxLimits {
    transmux::ts_demux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(PROBE_BYTES)
        .with_max_probe_backlog_total_bytes(usize::MAX)
        .with_max_unattributed_bytes(PROBE_BYTES)
        .with_max_degraded_events(max_degraded_events)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop)
}

fn is_degraded(e: &DemuxEvent) -> bool {
    matches!(e, DemuxEvent::InputDegraded { .. })
}

/// Feed in odd-sized chunks; drain after each feed only when `drain`, else
/// only once at the end. Returns (all events, final dropped counter).
fn run(mut demux: StreamingTsDemux, data: &[u8], drain: bool) -> (Vec<DemuxEvent>, u64) {
    let mut events = Vec::new();
    for chunk in data.chunks(PACKET * 13 + 5) {
        demux.feed(chunk).expect("valid timing");
        if drain {
            while let Some(e) = demux.poll_event() {
                events.push(e);
            }
        }
    }
    demux.finish().expect("valid timing");
    while let Some(e) = demux.poll_event() {
        events.push(e);
    }
    (events, demux.degraded_events_dropped())
}

#[test]
fn default_is_unbounded_and_unchanged() {
    let data = lossy_input();
    let (events, dropped) = run(
        StreamingTsDemux::new(test_harness::collect::ts_limits()),
        &data,
        false,
    );
    let degraded = events.iter().filter(|e| is_degraded(e)).count();
    assert!(
        degraded > 50,
        "fixture must be genuinely lossy, got {degraded}"
    );
    assert_eq!(dropped, 0);
}

#[test]
fn cap_bounds_undrained_queue_and_counts_overflow() {
    const CAP: usize = 10;
    let data = lossy_input();
    let (all, _) = run(
        StreamingTsDemux::new(test_harness::collect::ts_limits()),
        &data,
        false,
    );
    let total_degraded = all.iter().filter(|e| is_degraded(e)).count();
    assert!(total_degraded > CAP * 3);

    let (capped, dropped) = run(StreamingTsDemux::new(limits(CAP)), &data, false);
    let kept = capped.iter().filter(|e| is_degraded(e)).count();
    assert_eq!(kept, CAP, "queue holds exactly the cap");
    assert_eq!(
        kept as u64 + dropped,
        total_degraded as u64,
        "every degradation is either queued or counted"
    );
    // Nothing but InputDegraded is ever dropped.
    assert_eq!(
        capped.iter().filter(|e| !is_degraded(e)).count(),
        all.iter().filter(|e| !is_degraded(e)).count()
    );
}

#[test]
fn drained_caller_is_unaffected_by_a_generous_cap() {
    let data = lossy_input();
    let (plain, _) = run(
        StreamingTsDemux::new(test_harness::collect::ts_limits()),
        &data,
        true,
    );
    let (capped, dropped) = run(StreamingTsDemux::new(limits(1000)), &data, true);
    // Draining after each feed keeps the queue under the cap, so nothing is
    // lost: same event count, same degradations.
    assert_eq!(
        dropped, 0,
        "a drained caller under a generous cap loses nothing"
    );
    assert_eq!(plain.len(), capped.len());
    assert_eq!(
        plain.iter().filter(|e| is_degraded(e)).count(),
        capped.iter().filter(|e| is_degraded(e)).count()
    );
}
