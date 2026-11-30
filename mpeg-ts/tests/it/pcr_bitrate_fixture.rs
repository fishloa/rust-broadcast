//! `PcrBitrateEstimator` over the real France TNT PCR captures.

use mpeg_ts::TsPacket;
use mpeg_ts::bitrate::{PcrBitrate, PcrBitrateEstimator};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TS_PACKET_SIZE;

fn estimate(fixture: &str, only: Option<u16>) -> Option<PcrBitrate> {
    let bytes = test_fixtures::read(fixture);
    let mut estimator = PcrBitrateEstimator::new();
    for (index, chunk) in bytes.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let packet = TsPacket::parse(chunk).expect("aligned fixture packet");
        let pid = packet.header.pid;
        if only.is_some_and(|p| p != pid.value()) {
            continue;
        }
        if let Some(Ok(af)) = packet.adaptation_field()
            && let Some(pcr) = af.pcr
            && let Ok(clock) = pcr.to_clock27()
        {
            estimator.push(pid, index as u64, clock.ticks());
        }
    }
    estimator.best()
}

#[test]
fn a_real_multiplex_yields_a_plausible_bitrate_on_its_busiest_pcr_pid() {
    let best = estimate("ts/france-tnt-pcr.ts", None).expect("capture carries PCRs");
    assert!(best.samples() > 1);
    let mbps = best.bits_per_second() / 1_000_000.0;
    assert!(
        (1.0..100.0).contains(&mbps),
        "implausible multiplex bitrate {mbps} Mbit/s"
    );
}

#[test]
fn two_pcr_pids_are_kept_on_separate_clocks() {
    let bytes = test_fixtures::read("ts/france-tnt-pcr.ts");
    let mut pids = std::collections::BTreeSet::new();
    for chunk in bytes.chunks_exact(TS_PACKET_SIZE) {
        let packet = TsPacket::parse(chunk).expect("aligned fixture packet");
        if let Some(Ok(af)) = packet.adaptation_field()
            && af.pcr.is_some()
        {
            pids.insert(packet.header.pid);
        }
    }
    let pids: Vec<Pid> = pids.into_iter().collect();
    assert!(pids.len() >= 2, "fixture must carry at least two PCR PIDs");
    let all = estimate("ts/france-tnt-pcr.ts", None).expect("estimate");
    for pid in &pids {
        let alone = estimate("ts/france-tnt-pcr.ts", Some(pid.value())).expect("per-PID estimate");
        assert!(alone.samples() <= all.samples());
    }
}

#[test]
fn the_wrapped_capture_spans_the_same_time_as_the_original_pid() {
    let wrapped = estimate("ts/france-tnt-pcr-wrap.ts", None).expect("wrap capture estimate");
    let original =
        estimate("ts/france-tnt-pcr.ts", Some(wrapped.pid().value())).expect("original estimate");
    assert_eq!(wrapped.samples(), original.samples());
    assert!((wrapped.span_seconds() - original.span_seconds()).abs() < 1e-9);
}
