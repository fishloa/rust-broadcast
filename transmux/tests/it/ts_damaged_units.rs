//! The caller's damaged-unit policy over the public lossy capture
//! `ts/m6-single.ts` (missing about 80% of its E-AC-3 packets): `Drop` keeps
//! only units that arrived whole, `DeliverFlagged` adds the damaged ones, each
//! flagged, and every sample `Drop` delivers is present, byte for byte, in the
//! `DeliverFlagged` output.

use broadcast_core::damage::DamagePolicy;
use broadcast_core::ids::TrackId;
use test_harness::collect::{Collected, media_from_ts_units};
use transmux::{AfdPersistence, UnitLossPolicy};

/// `(PID, stream_type, units dropped)`: the three E-AC-3 PIDs (stream_type 6,
/// private PES); the Data PIDs configure and report nothing.
/// Each E-AC-3 PID's bounded units complete at their stated length before the
/// lost packets are reached, so each counts one fewer dropped unit than before
/// the `PesAssembler` change (131, 132: 22 -> 21).
const EXPECTED_NEVER_INTACT: [(u16, Option<u8>, u64); 3] =
    [(130, Some(6), 21), (131, Some(6), 21), (132, Some(6), 21)];

const CHUNK: usize = 64 * 1024;

/// `(PID, samples, flagged)`: the three E-AC-3 PIDs (0x82 0x83 0x84) lose every
/// unit to the decimation, so none announces a track under `Drop`. PID 0x8C
/// (140) now yields 6 samples, not 1: each of its bounded PES
/// (`PES_packet_length` 1 or 8 on `padding_stream`, 36 on its subtitle unit)
/// closes at its stated length as a whole unit once its bytes are in, instead
/// of being finished by the next PUSI and cut by whatever gap fell in between.
const EXPECTED_DROP: [(u16, usize, usize); 3] = [(140, 6, 0), (170, 1, 0), (171, 2, 0)];
/// PID 140 (0x8C) samples 8 -> 6 (flagged 7 -> 4) and the E-AC-3 PIDs
/// 42/45/50 -> 20/23/25: a bounded PES now closes at its stated length, and a
/// unit that cannot reach that length is discarded (the assembler's gap and
/// short-unit drops) instead of being spliced up to the next PUSI. A bounded
/// PES that is still short at end of stream is dropped too (`PesAssembler::flush`
/// hands out only an unbounded unit), so the last unit of PID 130 and PID 132
/// adds no frame: 20/25 -> 19/24.
const EXPECTED_DELIVER_FLAGGED: [(u16, usize, usize); 6] = [
    (130, 19, 19),
    (131, 23, 23),
    (132, 24, 24),
    (140, 6, 4),
    (170, 1, 0),
    (171, 2, 0),
];

fn demux(policy: UnitLossPolicy) -> Collected {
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
    let rows = by_pid(&demux(UnitLossPolicy::Drop));
    assert!(rows.iter().all(|&(_, _, flagged)| flagged == 0), "{rows:?}");
    assert_eq!(rows, EXPECTED_DROP, "{rows:?}");
}

#[test]
fn deliver_flagged_adds_the_damaged_units_and_keeps_every_dropped_policy_sample() {
    let dropped = demux(UnitLossPolicy::Drop);
    let delivered = demux(UnitLossPolicy::DeliverFlagged);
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

const LOSSLESS: &str = "ts/lossless-synthetic.ts";

/// `(PID, codec, samples)` of the synthetic lossless fixture, equal to what
/// `ffprobe -count_packets` reports for its four streams.
const LOSSLESS_TRACKS: [(u16, &str, usize); 4] = [
    (256, "AVC", 100),
    (257, "AAC", 189),
    (258, "AC-3", 125),
    (259, "E-AC-3", 125),
];

fn lossless(policy: UnitLossPolicy) -> Collected {
    let bytes = test_fixtures::read(LOSSLESS);
    media_from_ts_units(
        &bytes,
        CHUNK,
        AfdPersistence::UntilReplaced,
        DamagePolicy::default(),
        policy,
    )
    .expect("demux")
}

#[test]
fn the_lossless_fixture_carries_every_stream_with_no_damage_under_either_policy() {
    for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
        let media = lossless(policy);
        let mut rows: Vec<(u16, String, usize)> = media
            .tracks
            .iter()
            .map(|track| {
                (
                    track
                        .spec
                        .source_pid
                        .expect("a TS track names its PID")
                        .value(),
                    track.spec.config.name().replace(' ', "-"),
                    track.samples.len(),
                )
            })
            .collect();
        rows.sort_unstable();
        let want: Vec<(u16, String, usize)> = LOSSLESS_TRACKS
            .iter()
            .map(|&(pid, codec, samples)| (pid, codec.to_string(), samples))
            .collect();
        assert_eq!(rows, want, "{policy}");
        assert!(media.degraded.is_empty(), "{policy}: {:?}", media.degraded);
        assert!(
            media
                .tracks
                .iter()
                .flat_map(|t| &t.samples)
                .all(|s| !s.flags.damaged),
            "{policy}: no sample of a lossless stream is flagged"
        );
    }
}

#[test]
fn the_lossless_fixture_is_identical_under_both_policies() {
    let dropped = lossless(UnitLossPolicy::Drop);
    let delivered = lossless(UnitLossPolicy::DeliverFlagged);
    assert_eq!(dropped.tracks.len(), delivered.tracks.len());
    for (a, b) in dropped.tracks.iter().zip(&delivered.tracks) {
        assert_eq!(a.samples.len(), b.samples.len());
        for (x, y) in a.samples.iter().zip(&b.samples) {
            assert_eq!(x.data, y.data);
            assert_eq!(x.timing, y.timing);
            assert_eq!(x.flags, y.flags);
        }
    }
}

#[test]
fn the_lossless_fixture_goes_through_every_output() {
    use test_harness::cli_run::run_bytes;
    use transmux::cli::{Opts, OutputFormat};

    let bytes = test_fixtures::read(LOSSLESS);
    for &format in OutputFormat::ALL {
        let opts = Opts {
            format,
            segment_duration: 1,
            tracks: if format == OutputFormat::Smooth {
                vec![TrackId::new(1), TrackId::new(2)]
            } else {
                Vec::new()
            },
            ..Opts::default()
        };
        run_bytes(&bytes, &opts).unwrap_or_else(|error| panic!("{format}: {error}"));
    }
}

#[test]
fn the_cli_takes_the_policy_and_defaults_to_drop() {
    use clap::Parser;
    use transmux::cli::Args;

    let argv = |extra: &[&str]| {
        let mut argv = vec!["transmux", "-i", "in.ts", "-o", "out.cmaf"];
        argv.extend_from_slice(extra);
        Args::try_parse_from(argv)
    };
    assert_eq!(
        argv(&[]).expect("parses").damaged_units,
        UnitLossPolicy::Drop
    );
    assert_eq!(
        argv(&["--damaged-units", "deliver-flagged"])
            .expect("parses")
            .damaged_units,
        UnitLossPolicy::DeliverFlagged
    );
    assert!(argv(&["--damaged-units", "keep"]).is_err());
}

#[test]
fn the_cli_policy_changes_what_a_lossy_capture_packages() {
    use test_harness::cli_run::run_bytes;
    use transmux::cli::{Opts, OutputFormat};

    let bytes = test_fixtures::read("ts/m6-single.ts");
    let run = |damaged_units| {
        let opts = Opts {
            format: OutputFormat::Cmaf,
            damaged_units,
            ..Opts::default()
        };
        run_bytes(&bytes, &opts)
    };
    assert!(
        run(UnitLossPolicy::Drop).is_err(),
        "every audio unit of the capture is damaged, so Drop has no media to package"
    );
    run(UnitLossPolicy::DeliverFlagged).expect("DeliverFlagged packages the damaged audio");
}

fn never_intact(media: &Collected) -> Vec<(u16, Option<u8>, u64)> {
    let mut rows: Vec<(u16, Option<u8>, u64)> = media
        .degraded_at
        .iter()
        .filter_map(|record| match record.kind {
            transmux::InputDegradation::StreamNeverIntact {
                stream_type,
                units_dropped,
            } => Some((
                record.provenance.pid.expect("names the PID").value(),
                stream_type,
                units_dropped,
            )),
            _ => None,
        })
        .collect();
    rows.sort_unstable();
    rows
}

#[test]
fn drop_reports_each_declared_stream_that_never_yielded_an_intact_unit() {
    let rows = never_intact(&demux(UnitLossPolicy::Drop));
    assert_eq!(rows, EXPECTED_NEVER_INTACT);
}

#[test]
fn deliver_flagged_and_a_lossless_stream_report_none() {
    assert_eq!(never_intact(&demux(UnitLossPolicy::DeliverFlagged)), vec![]);
    assert_eq!(never_intact(&lossless(UnitLossPolicy::Drop)), vec![]);
}
