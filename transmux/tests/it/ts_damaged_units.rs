//! The caller's damaged-unit policy over the public lossy capture
//! `ts/m6-single.ts` (missing about 80% of its E-AC-3 packets): `Drop` keeps
//! only units that arrived whole, `DeliverFlagged` adds the damaged ones, each
//! flagged, and every sample `Drop` delivers is present, byte for byte, in the
//! `DeliverFlagged` output.

use broadcast_core::damage::DamagePolicy;
use test_harness::collect::{Collected, media_from_ts_units};
use transmux::{AfdPersistence, DamagedUnitPolicy};

const CHUNK: usize = 64 * 1024;

/// `(PID, samples, flagged)`: the three E-AC-3 PIDs (0x82 0x83 0x84) lose every
/// unit to the decimation, so none announces a track under `Drop`.
const EXPECTED_DROP: [(u16, usize, usize); 3] = [(140, 1, 0), (170, 1, 0), (171, 2, 0)];
const EXPECTED_DELIVER_FLAGGED: [(u16, usize, usize); 6] = [
    (130, 42, 42),
    (131, 45, 45),
    (132, 50, 50),
    (140, 8, 7),
    (170, 1, 0),
    (171, 2, 0),
];

fn demux(policy: DamagedUnitPolicy) -> Collected {
    let bytes = test_fixtures::read("ts/m6-single.ts");
    media_from_ts_units(
        &bytes,
        CHUNK,
        AfdPersistence::UntilReplaced,
        DamagePolicy::default(),
        policy,
    )
    .expect("demux")
}

fn by_pid(media: &Collected) -> Vec<(u16, usize, usize)> {
    let mut rows: Vec<(u16, usize, usize)> = media
        .tracks
        .iter()
        .map(|track| {
            (
                track
                    .spec
                    .source_pid
                    .expect("a TS track names its PID")
                    .value(),
                track.samples.len(),
                track.samples.iter().filter(|s| s.flags.damaged).count(),
            )
        })
        .collect();
    rows.sort_unstable();
    rows
}

#[test]
fn drop_delivers_only_whole_units_and_flags_nothing() {
    let rows = by_pid(&demux(DamagedUnitPolicy::Drop));
    assert!(rows.iter().all(|&(_, _, flagged)| flagged == 0), "{rows:?}");
    assert_eq!(rows, EXPECTED_DROP, "{rows:?}");
}

#[test]
fn deliver_flagged_adds_the_damaged_units_and_keeps_every_dropped_policy_sample() {
    let dropped = demux(DamagedUnitPolicy::Drop);
    let delivered = demux(DamagedUnitPolicy::DeliverFlagged);
    assert_eq!(by_pid(&delivered), EXPECTED_DELIVER_FLAGGED);
    for track in &dropped.tracks {
        let pid = track.spec.source_pid;
        let other = delivered
            .tracks
            .iter()
            .find(|candidate| candidate.spec.source_pid == pid)
            .expect("a track Drop announces is announced under DeliverFlagged");
        let mut remaining = other.samples.iter();
        for sample in &track.samples {
            assert!(
                remaining.any(|candidate| candidate.data == sample.data),
                "PID {pid:?}: a sample Drop delivers is missing under DeliverFlagged"
            );
        }
    }
}
