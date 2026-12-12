//! ST 2022-7 seamless merge checked against the source stream itself.
//!
//! Every synthetic datagram here carries its index in the source stream as
//! its payload. The checks read that index, never the ordinals the merger
//! assigns: the output must be the source order with no datagram twice and
//! none out of order between two `Resynchronised` reports, no datagram twice
//! within a wrap of the sequence space of output positions and four times
//! `max_skew + max_gap` of arrival time, even across a report (ST
//! 2022-7:2019 §7: a copy that arrives after `PT` is not used; beyond either
//! bound the bytes cannot tell a late copy from a sender replaying, Annex
//! A), and the packets missing between two delivered ones must be
//! exactly the reported loss runs, each starting at the sequence number the
//! source gave that index.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::damage::{DamageKind, Severity};
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const RTP_HEADER: usize = 12;
const MS: u64 = 1_000_000;
const US: u64 = 1_000;
const SSRC: u32 = 0x1234_5678;
const WRAP: u64 = 65_536;
const COUNT_LOST_GAPS: u32 = 4;

/// A synthetic RTP datagram whose payload is its index in the source.
fn packet(seq: u16, timestamp: u32, ssrc: u32, index: u64) -> Vec<u8> {
    let mut d = vec![0x80, 97];
    d.extend_from_slice(&seq.to_be_bytes());
    d.extend_from_slice(&timestamp.to_be_bytes());
    d.extend_from_slice(&ssrc.to_be_bytes());
    d.extend_from_slice(&index.to_be_bytes());
    d
}

fn index(d: &[u8]) -> u64 {
    u64::from_be_bytes(d[RTP_HEADER..RTP_HEADER + 8].try_into().unwrap())
}

/// The sender and its index: a replay after a resynchronisation is still the
/// same datagram, so the set of emitted identities never resets.
fn identity(d: &[u8]) -> (u32, u64) {
    (
        u32::from_be_bytes(d[RTP_HEADER - 4..RTP_HEADER].try_into().unwrap()),
        index(d),
    )
}

/// One arrival: when (ns), on which path, which datagram.
type Arrival = (u64, usize, Vec<u8>);

#[derive(Debug, Default)]
struct Merged {
    delivered: Vec<u64>,
    lost: Vec<(u16, u64)>,
    resyncs: usize,
    informational: usize,
    other_damage: Vec<String>,
}

/// The loss runs reported between the source indices `after` and `before`
/// must cover exactly the indices between them, in order.
fn check_runs(runs: &[(u16, u64)], after: u64, before: Option<u64>, seq_of: &impl Fn(u64) -> u16) {
    let mut at = after + 1;
    for (first, count) in runs {
        assert!(*count > 0, "an empty loss run after index {after}");
        assert_eq!(
            *first,
            seq_of(at),
            "loss run after index {after} starts at index {at}"
        );
        at += count;
    }
    if let Some(before) = before {
        assert_eq!(
            at,
            before,
            "indices {}..{before} are neither delivered nor reported lost (runs {runs:?})",
            after + 1
        );
    }
}

/// Feed `arrivals` in time order (ties in input order), running every
/// deadline that falls before the next arrival, then finish; check the
/// output against the source order (`seq_of` gives an index's sequence
/// number).
fn merge(
    paths: usize,
    bounds: MergeBounds,
    mut arrivals: Vec<Arrival>,
    seq_of: impl Fn(u64) -> u16,
) -> Merged {
    arrivals.sort_by_key(|(t, _, _)| *t);
    let mut m = SeamlessMerger::new(paths, bounds).unwrap();
    let mut merged = Merged::default();
    let mut emitted: BTreeMap<(u32, u64), (u64, Instant)> = BTreeMap::new();
    let horizon = (bounds.max_skew + bounds.max_gap) * COUNT_LOST_GAPS;
    let mut passed = 0u64;
    let mut last: Option<u64> = None;
    let mut runs: Vec<(u16, u64)> = Vec::new();
    let mut take = |m: &mut SeamlessMerger<Vec<u8>>, merged: &mut Merged| {
        while let Some(o) = m.poll() {
            match o {
                MergeOutput::Packet(p) => {
                    let i = index(p.datagram());
                    if let Some((at, first)) =
                        emitted.insert(identity(p.datagram()), (passed, p.arrived()))
                    {
                        assert!(
                            passed - at >= WRAP
                                || p.arrived().saturating_duration_since(first) > horizon,
                            "datagram {i} emitted twice within a wrap, across a resynchronisation or not"
                        );
                    }
                    passed += 1;
                    match last {
                        Some(prev) => {
                            assert!(
                                i > prev,
                                "index {i} delivered after {prev}: duplicated or out of order"
                            );
                            check_runs(&runs, prev, Some(i), &seq_of);
                        }
                        None => assert!(runs.is_empty(), "a loss before the first packet"),
                    }
                    runs.clear();
                    last = Some(i);
                    merged.delivered.push(i);
                }
                MergeOutput::Lost(l) => {
                    passed += l.count();
                    runs.push((l.first().get(), l.count()));
                    merged.lost.push((l.first().get(), l.count()));
                }
                MergeOutput::Damage(d) if d.kind() == DamageKind::Resynchronised => {
                    if let Some(prev) = last {
                        check_runs(&runs, prev, None, &seq_of);
                    }
                    runs.clear();
                    last = None;
                    merged.resyncs += 1;
                }
                MergeOutput::Damage(d) if d.severity() == Severity::Informational => {
                    merged.informational += 1;
                }
                MergeOutput::Damage(d) => merged.other_damage.push(format!("{d:?}")),
                _ => {}
            }
        }
    };
    for (t, path, d) in arrivals {
        let now = Instant::from_nanos(t);
        while let Some(due) = m.next_deadline().filter(|due| *due <= now) {
            m.on_deadline(due).unwrap();
            take(&mut m, &mut merged);
        }
        m.feed((PathId::new(path), d), now).unwrap();
        take(&mut m, &mut merged);
    }
    m.finish().unwrap();
    take(&mut m, &mut merged);
    if let Some(prev) = last {
        check_runs(&runs, prev, None, &seq_of);
    }
    merged
}

fn whole(n: u64) -> Vec<u64> {
    (0..n).collect()
}

/// rev-te2 B1 (probe P16): frames longer than half the sequence space, path
/// B late inside the class. 8K 4:2:2 10-bit 60p is about 69 000 packets per
/// frame at 4.1 M packets/s; class A's 10 ms is 41 000 packets.
#[test]
fn frames_longer_than_half_the_space_merge_exactly_at_the_class_edge() {
    for (per_frame, pps, class, lag) in [
        (69_000u64, 4_100_000u64, ReceiverClass::A, 41_000u64),
        (69_000, 4_100_000, ReceiverClass::A, 20_000),
        (33_000, 2_000_000, ReceiverClass::A, 20_000),
        (70_000, 1_000_000, ReceiverClass::C, 34_000),
    ] {
        let bounds = MergeBounds::for_stream(class, StreamClass::Hbr, pps);
        let gap = 1_000_000_000 / pps;
        let n = 3 * per_frame;
        let mut arrivals = Vec::new();
        for i in 0..n {
            let d = packet(i as u16, ((i / per_frame) as u32) * 1500, SSRC, i);
            if i != per_frame + 5 {
                arrivals.push((i * gap, 0, d.clone()));
            }
            if i + lag < n {
                arrivals.push(((i + lag) * gap, 1, d));
            }
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let case = format!("{per_frame}/frame {pps} pps {class} lag {lag}");
        assert_eq!(out.delivered.len() as u64, n, "{case}");
        assert_eq!(out.lost, Vec::new(), "{case}");
        assert_eq!((out.resyncs, &out.other_damage), (0, &Vec::new()), "{case}");
    }
}

/// Video at one packet per microsecond, class C HBR with `max_skew` set to
/// the lag: path A loses indices 5 and 150 003, path B index 90 000.
fn video(per_frame: u64, lag: u64, start: u64, profile: Profile) -> Merged {
    let bounds = MergeBounds::for_profile(profile, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(lag + 1));
    let n = 300_000u64;
    let mut arrivals = Vec::new();
    for j in 0..n {
        let i = j + start;
        let d = packet(i as u16, ((i / per_frame) as u32) * 1500, SSRC, i);
        if j != 5 && j != 150_003 {
            arrivals.push((j * US, 0, d.clone()));
        }
        if j != 90_000 {
            arrivals.push(((j + lag) * US, 1, d));
        }
    }
    merge(2, bounds, arrivals, |i| i as u16)
}

/// rev-te2 B1 (probe P6) and the surviving mutation (the per-timestamp
/// limit moved from a quarter to half the space): frames of any length, with
/// path B 40 000 packets late, merge exactly. Frames of 24 000 and 30 000
/// packets lie between the two limits.
#[test]
fn frames_of_any_length_merge_exactly_with_a_lag_beyond_half_the_space() {
    for per_frame in [4_000, 16_000, 24_000, 30_000, 40_000, 80_000] {
        let out = video(per_frame, 40_000, 0, Profile::Headend);
        assert_eq!(out.delivered, whole(300_000), "{per_frame} per frame");
        assert_eq!(out.lost, Vec::new(), "{per_frame} per frame");
        assert_eq!(out.resyncs, 0);
    }
}

/// rev-te2 probe P14: the merger starts in the middle of a frame.
#[test]
fn a_start_inside_a_frame_merges_exactly() {
    for per_frame in [12_000u64, 16_000, 16_383] {
        let start = per_frame - 100;
        let out = video(per_frame, 40_000, start, Profile::Headend);
        assert_eq!(out.delivered, (start..start + 300_000).collect::<Vec<_>>());
        assert_eq!(out.lost, Vec::new(), "{per_frame} per frame");
    }
}

/// rev-te3 m4: a path delayed far outside the class does not replay what the
/// in-class path delivered once that path ends, while its copies arrive
/// within four times `max_skew + max_gap` (80 ms here) of the originals.
/// Later than that (370 ms) a silence on every path would have lost the
/// count, and an identical datagram is a sender replaying: the late path is
/// adopted as a new stream and reported, never merged into the first.
#[test]
fn an_out_of_class_path_does_not_replay_after_the_good_path_ends() {
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Hbr);
    let pps = 270_000u64;
    let gap = 1_000_000_000 / pps;
    let n = 20_000u64;
    for (lag, resyncs) in [(15_000u64, 0usize), (100_000, 1)] {
        let mut arrivals = Vec::new();
        for i in 0..n {
            let d = packet(i as u16, (i as u32) * 48, SSRC, i);
            arrivals.push((i * gap, 0, d.clone()));
            arrivals.push(((i + lag) * gap, 1, d));
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        assert_eq!(&out.delivered[..n as usize], &whole(n)[..], "lag {lag}");
        assert_eq!((out.lost.len(), out.resyncs), (0, resyncs), "lag {lag}");
        if resyncs == 0 {
            assert_eq!(out.delivered.len() as u64, n, "lag {lag}: no replay");
        }
        assert!(
            out.informational >= 1,
            "lag {lag}: the late path is reported"
        );
    }
}

/// rev-te4 m4: a path a whole second (4.6 wraps) behind, which never
/// overlaps the live path. Its copies arrive long after their `PT` (§7), but
/// beyond the wrap the merger remembers, nothing in their bytes tells them
/// from a sender restarting with this SSRC (Annex A): once the live path has
/// ended the late path is adopted as a new stream and reported, never merged
/// into the first one.
#[test]
fn a_path_more_than_a_wrap_late_is_adopted_with_a_report_after_the_live_path_ends() {
    let bounds = MergeBounds::for_stream(ReceiverClass::A, StreamClass::Hbr, 4_100_000);
    let gap = 1_000_000_000 / 4_100_000;
    let n = 200_000u64;
    let lag = 1_000_000_000u64;
    let mut arrivals = Vec::new();
    for i in 0..n {
        let d = packet(i as u16, ((i / 5_000) as u32) * 1500, SSRC, i);
        arrivals.push((i * gap, 0, d.clone()));
        arrivals.push((i * gap + lag, 1, d));
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    assert_eq!(
        &out.delivered[..n as usize],
        &whole(n)[..],
        "the live stream"
    );
    assert_eq!((out.lost.len(), out.resyncs), (0, 1));
}

/// rev-te3 M2: every path is silent for one second at 270 kpps. The
/// sequence number may have wrapped many times, so the merger must either
/// resynchronise or report the true lost count, for every preset.
#[test]
fn an_all_path_outage_of_one_second_is_resynchronised_for_every_preset() {
    let pps = 270_000u64;
    let gap = 1_000_000_000 / pps;
    let down = pps;
    for profile in [
        Profile::Embedded,
        Profile::Device,
        Profile::Server,
        Profile::Headend,
    ] {
        let bounds = MergeBounds::for_profile(profile, ReceiverClass::A, StreamClass::Hbr);
        let mut arrivals = Vec::new();
        let mut t = 0u64;
        for i in 0..200u64 + down {
            if (100..100 + down).contains(&i) {
                t += gap;
                continue;
            }
            let d = packet(i as u16, (i as u32) * 48, SSRC, i);
            for path in 0..2 {
                arrivals.push((t + path as u64 * 100, path, d.clone()));
            }
            t += gap;
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let lost = out.lost.iter().map(|(_, count)| *count).sum::<u64>();
        assert!(
            out.resyncs == 1 || lost >= down,
            "{profile}: resyncs={} lost={lost}",
            out.resyncs
        );
    }
}

/// rev-te3 M1 (probe N10): a bursty sender (a frame at line rate, then
/// idle) with path B 12 or 15 ms late, outside class A, under the Server
/// preset the review used (a 2 700-packet window, shorter than a frame) and
/// a 4.1 Mpps stream. The sender's idle between frames is not an outage: B's
/// copies are excess, never output, and no stream is adopted, whatever
/// `max_gap` says.
#[test]
fn a_bursty_sender_does_not_make_an_out_of_class_path_replace_the_stream() {
    let server = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Hbr);
    let uhd = MergeBounds::for_stream(ReceiverClass::A, StreamClass::Hbr, 4_100_000);
    let cases = [
        ("Server", server, 12, None),
        ("Server", server, 15, None),
        ("Server", server, 12, Some(17)),
        ("Server", server, 12, Some(100)),
        ("4.1 Mpps", uhd, 12, None),
        ("4.1 Mpps", uhd, 12, Some(17)),
        ("4.1 Mpps", uhd, 15, None),
    ];
    for (preset, bounds, delay_ms, max_gap) in cases {
        let bounds = match max_gap {
            Some(ms) => bounds.with_max_gap(Duration::from_millis(ms)),
            None => bounds,
        };
        let frame = 5_000u64;
        let n = 10 * frame;
        let frame_ns = 16_683_333;
        let mut arrivals = Vec::new();
        for i in 0..n {
            let d = packet(i as u16, ((i / frame) as u32) * 1500, SSRC, i);
            let at = (i / frame) * frame_ns + (i % frame) * 100;
            arrivals.push((at, 0, d.clone()));
            arrivals.push((at + delay_ms * MS, 1, d));
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let case = format!("{preset}, B {delay_ms} ms late, max_gap {max_gap:?}");
        assert_eq!(out.delivered, whole(n), "{case}");
        assert_eq!((out.lost.len(), out.resyncs), (0, 0), "{case}");
        assert!(
            out.informational >= 1,
            "{case}: B's excess copies are reported"
        );
        assert_eq!(out.other_damage, Vec::<String>::new(), "{case}");
    }
}

/// rev-te2 M1 (probe P10): the timestamp jumps backward while the sequence
/// number continues (RFC 3550 §5.1 lets it). Nothing is dropped.
#[test]
fn a_backward_timestamp_jump_with_continuous_sequence_numbers_loses_nothing() {
    let cases = [
        (Profile::Device, 20_000u32),
        (Profile::Device, 33_000),
        (Profile::Device, 40_000),
        (Profile::Device, 60_000),
        (Profile::Device, 65_000),
        (Profile::Embedded, 40_000),
    ];
    for (profile, back) in cases {
        let bounds = MergeBounds::for_profile(profile, ReceiverClass::A, StreamClass::Sbr);
        let mut arrivals = Vec::new();
        for i in 0..400u64 {
            let ts = 10_000_000u32
                .wrapping_add((i as u32) * 48)
                .wrapping_sub(if i >= 200 { back * 48 } else { 0 });
            let d = packet(i as u16, ts, SSRC, i);
            arrivals.push((i * MS, 0, d.clone()));
            arrivals.push((i * MS + 100 * US, 1, d));
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let case = format!("{profile} back {back}");
        assert_eq!(out.delivered, whole(400), "{case}");
        assert_eq!(
            (out.lost.len(), out.resyncs, out.informational),
            (0, 0, 0),
            "{case}"
        );
    }
}

/// rev-te2 M2 (probe P11): the sender pauses (both paths silent, sequence
/// number continuing), resumes, and 30 ms after its last packet a restarted
/// sender (new SSRC, new sequence numbers) takes over. The pause does not
/// stretch the outage timeout: the new stream is adopted whole. A pause
/// long enough to lose every path's sequence count restarts the ordinals,
/// so it is reported as well.
#[test]
fn a_sender_restart_after_an_earlier_pause_is_adopted() {
    for pause_s in [0u64, 5, 30] {
        let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr);
        let mut arrivals = Vec::new();
        let mut t = 0u64;
        for i in 0..200u64 {
            if i == 100 {
                t += pause_s * 1_000 * MS;
            }
            let d = packet(i as u16, (i as u32) * 48, SSRC, i);
            arrivals.push((t, 0, d.clone()));
            arrivals.push((t + US, 1, d));
            t += MS;
        }
        t += 30 * MS;
        for i in 200..2_200u64 {
            let seq = (29_800 + i) as u16;
            let d = packet(seq, u32::from(seq) * 48, SSRC + 9, i);
            arrivals.push((t, 0, d.clone()));
            arrivals.push((t + US, 1, d));
            t += MS;
        }
        let out = merge(2, bounds, arrivals, |i| {
            if i < 200 {
                i as u16
            } else {
                (29_800 + i) as u16
            }
        });
        assert_eq!(out.delivered, whole(2_200), "pause {pause_s} s");
        let pause_resync = usize::from(pause_s > 0);
        assert_eq!(
            (out.lost.len(), out.resyncs),
            (0, 1 + pause_resync),
            "pause {pause_s} s: a silence on every path that long loses the count"
        );
    }
}

/// The outage timeout is bounded whatever the stream did before: it never
/// exceeds `max_skew` plus two of the longest packet gap the bounds allow.
#[test]
fn the_outage_timeout_stays_bounded_after_a_pause() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr);
    let mut m = SeamlessMerger::new(2, bounds).unwrap();
    let mut t = 0u64;
    for i in 0..300u64 {
        if i == 100 {
            t += 30_000 * MS;
        }
        let d = packet(i as u16, (i as u32) * 48, SSRC, i);
        m.on_deadline(Instant::from_nanos(t)).unwrap();
        m.feed((PathId::new(0), d), Instant::from_nanos(t)).unwrap();
        while m.poll().is_some() {}
        assert!(
            m.outage_after() <= 3 * bounds.max_skew,
            "outage_after {:?} after packet {i}",
            m.outage_after()
        );
        t += MS;
    }
}

/// rev-te2 M4 (probes P12, P12b): long frames, class C HBR, path B behind.
/// A packet lost on both paths is followed by one only path A lost; path
/// B's copy of the second fills its hole, in order or reordered.
#[test]
fn a_second_hole_is_filled_by_the_slower_path() {
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr);
    let n = 200_000u64;
    for (per_frame, lag) in [(20_000u64, 12_000u64), (20_000, 3_000), (10_000, 12_000)] {
        let both = 2 * per_frame + per_frame / 2;
        let only_a = both + 10;
        let source = |i: u64| packet(i as u16, ((i / per_frame) as u32) * 1500, SSRC, i);

        let mut arrivals = Vec::new();
        for i in 0..n {
            if i != both && i != only_a {
                arrivals.push((i * US, 0, source(i)));
            }
            if i != both {
                arrivals.push(((i + lag) * US, 1, source(i)));
            }
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let case = format!("{per_frame}/frame lag {lag}");
        assert_eq!(out.lost, vec![(both as u16, 1)], "{case}");
        assert_eq!(out.delivered.len() as u64, n - 1, "{case}");

        let mut arrivals = Vec::new();
        for i in 0..n {
            if i != both && i != only_a {
                arrivals.push((i * US, 0, source(i)));
            }
            let at = if i == both {
                (only_a + lag) * US + US / 2
            } else {
                (i + lag) * US
            };
            arrivals.push((at, 1, source(i)));
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        assert_eq!(out.lost, Vec::new(), "{case} reordered");
        assert_eq!(out.delivered, whole(n), "{case} reordered");
    }
}

/// rev-te2 M3 (probe P13): path B lags by whole wraps of the sequence
/// space, so its stale datagrams carry sequence numbers inside the window.
/// None is ever emitted, the live stream is delivered whole, and the path is
/// reported.
#[test]
fn a_path_lagging_by_whole_wraps_is_reported_and_never_merged() {
    for (profile, lag) in [
        (Profile::Device, 2 * 65_536 - 5),
        (Profile::Device, 65_536 + 100),
        (Profile::Server, 2 * 65_536 - 1_000),
        (Profile::Device, 65_536),
        (Profile::Server, 40_000),
    ] {
        let bounds = MergeBounds::for_profile(profile, ReceiverClass::A, StreamClass::Sbr);
        let n = lag + 20_000;
        let gap = 20 * US;
        let mut arrivals = Vec::new();
        for i in 0..n {
            let d = packet(i as u16, (i as u32) * 2, SSRC, i);
            arrivals.push((i * gap, 0, d.clone()));
            if i + lag < n {
                arrivals.push(((i + lag) * gap, 1, d));
            }
        }
        let out = merge(2, bounds, arrivals, |i| i as u16);
        let case = format!("{profile} lag {lag}");
        assert_eq!(out.delivered, whole(n), "{case}");
        assert_eq!((out.lost.len(), out.resyncs), (0, 0), "{case}");
        assert!(
            out.informational >= 1,
            "{case}: the lagging path is reported"
        );
        assert_eq!(out.other_damage, Vec::<String>::new(), "{case}");
    }
}

/// The same whole-wrap lag while the live path loses packets: the stale
/// path's datagrams sit on the very sequence numbers of the holes and fill
/// none of them.
#[test]
fn a_stale_path_fills_no_hole() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr);
    let lag = 65_536u64;
    let n = lag + 20_000;
    let gap = 100 * US;
    let lost_on_a = |i: u64| i > lag && i.is_multiple_of(997);
    let mut arrivals = Vec::new();
    for i in 0..n {
        let d = packet(i as u16, (i as u32) * 2, SSRC, i);
        if !lost_on_a(i) {
            arrivals.push((i * gap, 0, d.clone()));
        }
        if i + lag < n {
            arrivals.push(((i + lag) * gap + gap / 2, 1, d));
        }
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    let expected: Vec<u64> = (0..n).filter(|i| !lost_on_a(*i)).collect();
    assert_eq!(out.delivered, expected);
    let losses: Vec<(u16, u64)> = (0..n)
        .filter(|i| lost_on_a(*i))
        .map(|i| (i as u16, 1))
        .collect();
    assert_eq!(out.lost, losses);
    assert_eq!(out.resyncs, 0);
}

/// rev-te2 probe P15: one packet per 60 Hz frame on a class A receiver (the
/// packet interval is longer than `PD`).
#[test]
fn a_sparse_stream_merges_exactly() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr);
    let mut arrivals = Vec::new();
    for i in 0..300u64 {
        let d = packet(i as u16, (i as u32) * 1500, SSRC, i);
        arrivals.push((i * 16_683_333, 0, d.clone()));
        arrivals.push((i * 16_683_333 + 2 * MS, 1, d));
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    assert_eq!(out.delivered, whole(300));
    assert_eq!((out.lost.len(), out.resyncs, out.informational), (0, 0, 0));
}

/// rev-te2 n1 (probe P3): a stream faster than the bounds were built for
/// loses one packet on both paths. The window overflows while the hole
/// waits: the hole is given up early and reported, nothing else is.
#[test]
fn a_stream_faster_than_its_bounds_reports_only_the_real_loss() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::C, StreamClass::Sbr);
    let n = 48_000u64;
    let gap = 1_000_000_000 / n;
    let mut arrivals = Vec::new();
    for i in (0..n).filter(|i| *i != 100) {
        let d = packet(i as u16, (i as u32) * 6, SSRC, i);
        arrivals.push((i * gap, 0, d.clone()));
        arrivals.push((i * gap + US, 1, d));
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    assert_eq!(out.lost, vec![(100, 1)]);
    assert_eq!(out.delivered.len() as u64, n - 1);
    assert_eq!((out.resyncs, out.informational), (0, 0));
    assert_eq!(out.other_damage, Vec::<String>::new());
}

/// A window wider than the whole sequence space (the Server class C SBR
/// preset holds 121 500 packets): path B is 100 000 packets late, and each
/// path loses packets only the other carries.
#[test]
fn a_window_wider_than_the_sequence_space_merges_exactly() {
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Sbr);
    assert!(bounds.max_held > 65_536);
    let lag = 100_000u64;
    let n = 400_000u64;
    let gap = 1_000_000_000 / 270_000;
    let mut arrivals = Vec::new();
    for i in 0..n {
        let d = packet(i as u16, (i as u32) * 100, SSRC, i);
        if i != 7 && i != 250_003 {
            arrivals.push((i * gap, 0, d.clone()));
        }
        if i != 90_000 && i + lag < n {
            arrivals.push(((i + lag) * gap, 1, d));
        }
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    assert_eq!(out.delivered, whole(n));
    assert_eq!((out.lost.len(), out.resyncs), (0, 0));
}

/// A run just short of three quarters of the sequence space is lost on
/// every path: it is counted exactly (the part beyond the window at once,
/// the rest when its wait expires).
#[test]
fn a_run_lost_on_every_path_is_counted_exactly_up_to_three_quarters_of_the_space() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr);
    let run = 49_000u64;
    let mut arrivals = Vec::new();
    let mut t = 0;
    for i in (0..300u64).chain(300 + run..600 + run) {
        arrivals.push((t, 0, packet(i as u16, (i as u32) * 48, SSRC, i)));
        t += 100 * US;
    }
    let out = merge(1, bounds, arrivals, |i| i as u16);
    assert_eq!(out.lost.first().map(|l| l.0), Some(300));
    assert_eq!(out.lost.iter().map(|l| l.1).sum::<u64>(), run);
    assert_eq!(out.delivered.len(), 600);
    assert_eq!(out.resyncs, 0);
}

/// A packet up to a quarter of the sequence space behind its path's newest
/// is a late copy, not a jump ahead.
#[test]
fn a_packet_a_quarter_of_the_space_behind_its_path_is_late() {
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr);
    let mut arrivals = Vec::new();
    let mut t = 0;
    for i in 0..40_000u64 {
        arrivals.push((t, 0, packet(i as u16, (i as u32) * 48, SSRC, i)));
        t += US;
        if i == 30_000 {
            for old in [30_000 - 16_000u64, 30_001 - 16_000] {
                arrivals.push((t, 0, packet(old as u16, (old as u32) * 48, SSRC, old)));
                t += US;
            }
        }
    }
    let out = merge(1, bounds, arrivals, |i| i as u16);
    assert_eq!(out.delivered, whole(40_000));
    assert_eq!((out.lost.len(), out.resyncs), (0, 0));
}

/// A path that appears long after the startup, 40 000 packets behind with a
/// 40 500-packet window: its sequence numbers also read as 25 536 ahead.
/// The reading ahead is refuted when the stream gets there, the path is
/// confirmed when it reaches what the stream delivered since it appeared,
/// and from then on it fills path A's holes: one path A opened while B was
/// still on trial, one later.
#[test]
fn a_path_joining_late_beyond_half_the_space_is_confirmed_within_its_lag() {
    let lag = 40_000u64;
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(lag + 1));
    let n = 300_000u64;
    let mut arrivals = Vec::new();
    for i in 0..n {
        let d = packet(i as u16, (i as u32) * 100, SSRC, i);
        if i != 105_000 && i != 190_000 {
            arrivals.push((i * US, 0, d.clone()));
        }
        if i >= 60_000 && i != 150_000 && i + lag < n {
            arrivals.push(((i + lag) * US, 1, d));
        }
    }
    let out = merge(2, bounds, arrivals, |i| i as u16);
    assert_eq!(out.delivered, whole(n));
    assert_eq!((out.lost.len(), out.resyncs, out.informational), (0, 0, 1));
}
