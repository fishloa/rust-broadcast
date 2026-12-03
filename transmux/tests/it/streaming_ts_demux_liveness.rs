//! Live liveness of `StreamingTsDemux` on sparse multi-program captures: a PID
//! stuck in `Probing` must not hold already-resolved PIDs back until
//! `finish()`.

use std::collections::BTreeMap;
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const CHUNK: usize = 64 * 1024;
const SEAM_TAIL_FRAMES: usize = 12;
const TS_PACKET: usize = 188;
/// PR runs feed the 20 MB `test-062` capture only this prefix (its first
/// sample arrives within the first few hundred KB); the whole capture runs
/// when `RUST_BROADCAST_SOAK` is set.
const PR_PREFIX_PACKETS: usize = 12_000;

fn pr_prefix(data: &[u8]) -> &[u8] {
    if std::env::var_os("RUST_BROADCAST_SOAK").is_some() {
        data
    } else {
        &data[..data.len().min(PR_PREFIX_PACKETS * TS_PACKET)]
    }
}

struct Run {
    first_sample_byte: Option<usize>,
    before_finish_samples: usize,
    before_finish_tracks: usize,
    total_samples: usize,
    total_tracks: usize,
    per_track: BTreeMap<u32, usize>,
}

fn run(data: &[u8]) -> Run {
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut r = Run {
        first_sample_byte: None,
        before_finish_samples: 0,
        before_finish_tracks: 0,
        total_samples: 0,
        total_tracks: 0,
        per_track: BTreeMap::new(),
    };
    let mut fed = 0usize;
    for ch in data.chunks(CHUNK) {
        d.feed(ch).expect("valid timing");
        fed += ch.len();
        while let Some(e) = d.poll_event() {
            match e {
                DemuxEvent::Sample { track_id, .. } => {
                    r.before_finish_samples += 1;
                    r.total_samples += 1;
                    *r.per_track.entry(track_id.value()).or_default() += 1;
                    r.first_sample_byte.get_or_insert(fed);
                }
                DemuxEvent::TrackAdded(_) => {
                    r.before_finish_tracks += 1;
                    r.total_tracks += 1;
                }
                _ => {}
            }
        }
    }
    d.finish().expect("valid timing");
    while let Some(e) = d.poll_event() {
        match e {
            DemuxEvent::Sample { track_id, .. } => {
                r.total_samples += 1;
                *r.per_track.entry(track_id.value()).or_default() += 1;
            }
            DemuxEvent::TrackAdded(_) => r.total_tracks += 1,
            _ => {}
        }
    }
    r
}

fn report(name: &str, r: &Run) {
    eprintln!(
        "{name}: before finish tracks={} samples={} first_sample_byte={:?}; total tracks={} samples={}; per_track={:?}",
        r.before_finish_tracks,
        r.before_finish_samples,
        r.first_sample_byte,
        r.total_tracks,
        r.total_samples,
        r.per_track
    );
}

#[test]
fn csa2_plain_delivers_before_finish() {
    let Some(data) = test_fixtures::require_bytes("crypto/csa2-plain.ts", "csa2_plain_delivers")
    else {
        return;
    };
    let r = run(&data);
    report("csa2-plain", &r);
    assert!(r.before_finish_samples > 0, "no sample before finish()");
}

#[test]
fn test_062_delivers_before_finish() {
    let Some(p) = test_fixtures::tsduck("input/test-062.ts", "test_062_delivers") else {
        return;
    };
    let data = std::fs::read(p).unwrap();
    let r = run(pr_prefix(&data));
    report("test-062", &r);
    assert!(r.before_finish_samples > 0, "no sample before finish()");
}

type PerPid = BTreeMap<u16, Vec<(Option<i64>, Vec<u8>)>>;

fn per_source_pid(data: &[u8], strict: bool, chunk: usize) -> PerPid {
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
    if strict {
        d = d.with_strict_pmt_order();
    }
    let mut pid_of: BTreeMap<u32, u16> = BTreeMap::new();
    let mut out = PerPid::new();
    let mut drain = |d: &mut StreamingTsDemux| {
        while let Some(e) = d.poll_event() {
            match e {
                DemuxEvent::TrackAdded(spec) => {
                    pid_of.insert(spec.track_id.value(), spec.source_pid.unwrap().value());
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => out
                    .entry(pid_of[&track_id.value()])
                    .or_default()
                    .push((sample.timing.and_then(|t| t.dts()), sample.data.to_vec())),
                _ => {}
            }
        }
    };
    for ch in data.chunks(chunk) {
        d.feed(ch).expect("valid timing");
        drain(&mut d);
    }
    d.finish().expect("valid timing");
    drain(&mut d);
    out
}

#[test]
fn live_policy_loses_nothing_and_keeps_per_track_order_versus_strict() {
    for (rel, tsduck) in [("crypto/csa2-plain.ts", false), ("input/test-062.ts", true)] {
        let who = "live_policy_loses_nothing";
        let path = if tsduck {
            test_fixtures::tsduck(rel, who)
        } else {
            test_fixtures::require(rel, who)
        };
        let Some(path) = path else {
            return;
        };
        let data = std::fs::read(path).unwrap();
        let data = if tsduck { pr_prefix(&data) } else { &data[..] };
        let strict = per_source_pid(data, true, data.len());
        let live_big = per_source_pid(data, false, CHUNK);
        let live_one = per_source_pid(data, false, 188);
        assert!(!strict.is_empty(), "{rel}: strict run produced nothing");
        assert_eq!(strict, live_big, "{rel}: live policy changed a track");
        assert_eq!(live_one, live_big, "{rel}: live policy is chunk-dependent");
    }
}

#[test]
fn strict_pmt_order_keeps_the_head_of_line_wait() {
    let Some(data) = test_fixtures::require_bytes("crypto/csa2-plain.ts", "strict_pmt_order")
    else {
        return;
    };
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits()).with_strict_pmt_order();
    let mut before_finish = 0usize;
    for ch in data.chunks(CHUNK) {
        d.feed(ch).expect("valid timing");
        while let Some(e) = d.poll_event() {
            before_finish += usize::from(matches!(e, DemuxEvent::Sample { .. }));
        }
    }
    assert_eq!(before_finish, 0, "strict order delivers only at finish()");
}

fn samples_after(demux: &mut StreamingTsDemux) -> usize {
    let mut n = 0;
    while let Some(e) = demux.poll_event() {
        n += usize::from(matches!(e, DemuxEvent::Sample { .. }));
    }
    n
}

#[test]
fn release_silent_heads_unblocks_a_unit_whose_declared_video_never_came() {
    for rel in ["ts/m6-single.ts", "ts/tnt-5w-12732v-isi6-10s.ts"] {
        let data = test_fixtures::read(rel);
        let data = &data[..data.len() / 188 * 188];

        let mut waiting = StreamingTsDemux::new(test_harness::collect::ts_limits_delivering());
        waiting.feed(data).expect("valid timing");
        assert_eq!(
            samples_after(&mut waiting),
            0,
            "{rel}: nothing before finish"
        );

        let mut released = StreamingTsDemux::new(test_harness::collect::ts_limits_delivering());
        released.feed(data).expect("valid timing");
        released.release_silent_heads().expect("valid timing");
        assert!(
            samples_after(&mut released) > 0,
            "{rel}: a silent declared PID still blocks its program after the unit ended"
        );
    }
}

#[test]
fn restart_timeline_keeps_tracks_and_ids_across_the_seam() {
    let data = test_fixtures::read("ts/h264-aac-40s.ts");
    let data = &data[..data.len() / 188 * 188];
    let half = data.len() / 188 / 2 * 188;

    let collect = |restart: bool| {
        let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
        let mut added = Vec::new();
        let mut samples: BTreeMap<u32, usize> = BTreeMap::new();
        let mut drain = |d: &mut StreamingTsDemux| {
            while let Some(e) = d.poll_event() {
                match e {
                    DemuxEvent::TrackAdded(s) => added.push((s.track_id.value(), s.source_pid)),
                    DemuxEvent::Sample { track_id, .. } => {
                        *samples.entry(track_id.value()).or_default() += 1;
                    }
                    _ => {}
                }
            }
        };
        d.feed(&data[..half]).expect("valid timing");
        drain(&mut d);
        if restart {
            d.restart_timeline().expect("valid timing");
            drain(&mut d);
        }
        d.feed(&data[half..]).expect("valid timing");
        d.finish().expect("valid timing");
        drain(&mut d);
        (added, samples)
    };
    let (plain_added, plain_samples) = collect(false);
    let (cut_added, cut_samples) = collect(true);
    assert_eq!(cut_added, plain_added, "a seam must not re-announce tracks");
    for (id, want) in &plain_samples {
        let got = cut_samples[id];
        assert!(
            want.abs_diff(got) <= SEAM_TAIL_FRAMES,
            "track {id}: {got} vs {want}"
        );
    }
}
