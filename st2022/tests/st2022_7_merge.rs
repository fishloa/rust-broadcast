//! ST 2022-7 seamless merge over paths derived from real RTP streams, and
//! over synthetic streams shaped as the input streams §4.5 names.
//!
//! `private/fixtures/rtp/st2022-7/path-{a,b}.dgrams` are the 2062-packet
//! ffmpeg L24 stream `rtp/st2110-audio/l24-48k-st-2ch-1ms.dgrams` with path A
//! missing every index `% 17 == 3` and path B every index `% 23 == 5`; both
//! miss indices 258, 649, 1040, 1431 and 1822. The files carry no timing, so
//! each test lays them on an arrival schedule (1 ms per packet, the stream's
//! packet time) with the skew, reordering and wraps it needs. Every merge
//! here also checks that each sequence number between the first and the last
//! delivered packet is delivered once or lost in exactly one reported run;
//! `st2022_7_ground_truth.rs` checks synthetic streams against the source
//! index each datagram carries.

use std::process::Command;
use std::time::Duration;

use broadcast_core::damage::{Damage, DamageKind};
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PACKET_RATE_DEVICE, PACKET_RATE_EMBEDDED, PACKET_RATE_HEADEND,
    PACKET_RATE_SERVER, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const SOURCE: &str = "rtp/st2110-audio/l24-48k-st-2ch-1ms.dgrams";
const PATH_A: &str = "rtp/st2022-7/path-a.dgrams";
const PATH_B: &str = "rtp/st2022-7/path-b.dgrams";
const VIDEO: &str = "rtp/st2110-video/ycbcr422-10-320x180.dgrams";
const LOST_ON_BOTH: [usize; 5] = [258, 649, 1040, 1431, 1822];
const RTP_HEADER: usize = 12;
const MS: u64 = 1_000_000;
const US: u64 = 1_000;
const PACKET_TIME: u64 = MS;
const BYTES_PER_FRAME: usize = 6;
const SSRC: u32 = 0x1234_5678;

fn datagrams(rel: &str) -> Option<Vec<Vec<u8>>> {
    let path = test_fixtures::require(rel, "st2022_7_merge")?;
    let bytes = std::fs::read(path).expect("fixture readable");
    let mut out = Vec::new();
    let mut rest = bytes.as_slice();
    while let [hi, lo, tail @ ..] = rest {
        let len = usize::from(u16::from_be_bytes([*hi, *lo]));
        out.push(tail[..len].to_vec());
        rest = &tail[len..];
    }
    Some(out)
}

fn seq(d: &[u8]) -> u16 {
    u16::from_be_bytes([d[2], d[3]])
}

fn timestamp(d: &[u8]) -> u32 {
    u32::from_be_bytes([d[4], d[5], d[6], d[7]])
}

/// A synthetic RTP datagram whose payload is its index in the stream.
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

struct Fixture {
    source: Vec<Vec<u8>>,
    a: Vec<(usize, Vec<u8>)>,
    b: Vec<(usize, Vec<u8>)>,
}

fn fixture() -> Option<Fixture> {
    let source = datagrams(SOURCE)?;
    let first = seq(&source[0]);
    let index = |d: Vec<u8>| (usize::from(seq(&d).wrapping_sub(first)), d);
    Some(Fixture {
        a: datagrams(PATH_A)?.into_iter().map(index).collect(),
        b: datagrams(PATH_B)?.into_iter().map(index).collect(),
        source,
    })
}

/// One arrival: when (ns), on which path, which datagram.
type Arrival = (u64, usize, Vec<u8>);

/// Feed arrivals in time order (ties in input order), calling `on_deadline`
/// whenever a wait expires before the next arrival, then finish; check the
/// output's accounting.
fn merge(bounds: MergeBounds, mut arrivals: Vec<Arrival>) -> Vec<MergeOutput<Vec<u8>>> {
    arrivals.sort_by_key(|(t, _, _)| *t);
    let paths = arrivals.iter().map(|(_, p, _)| p + 1).max().unwrap_or(1);
    let mut m = SeamlessMerger::new(paths, bounds).unwrap();
    let mut out = Vec::new();
    for (t, path, d) in arrivals {
        let now = Instant::from_nanos(t);
        while let Some(due) = m.next_deadline().filter(|due| *due <= now) {
            m.on_deadline(due).unwrap();
            out.extend(std::iter::from_fn(|| m.poll()));
        }
        m.feed((PathId::new(path), d), now).unwrap();
        out.extend(std::iter::from_fn(|| m.poll()));
        assert!(m.held() <= bounds.max_waiting(paths));
    }
    m.finish().unwrap();
    out.extend(std::iter::from_fn(|| m.poll()));
    check_accounting(&out);
    out
}

/// Between resynchronisations, every packet's ordinal is one more than the
/// end of the packet or loss run before it: no duplicate, no reordering, and
/// no sequence number that is neither delivered nor reported lost.
fn check_accounting(out: &[MergeOutput<Vec<u8>>]) {
    let mut next: Option<u64> = None;
    for o in out {
        match o {
            MergeOutput::Packet(p) => {
                if let Some(n) = next {
                    assert_eq!(p.ordinal(), n, "packet seq {}", p.seq().get());
                }
                next = Some(p.ordinal() + 1);
            }
            MergeOutput::Lost(l) => {
                if let Some(n) = next {
                    assert_eq!(l.ordinal(), n, "loss at seq {}", l.first().get());
                }
                next = Some(l.ordinal() + l.count());
            }
            MergeOutput::Damage(d) if d.kind() == DamageKind::Resynchronised => next = None,
            _ => {}
        }
    }
}

fn schedule(path: usize, packets: &[(usize, Vec<u8>)], delay: u64) -> Vec<Arrival> {
    packets
        .iter()
        .map(|(i, d)| (*i as u64 * PACKET_TIME + delay, path, d.clone()))
        .collect()
}

fn class_a() -> MergeBounds {
    MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr)
}

fn packets(out: &[MergeOutput<Vec<u8>>]) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            MergeOutput::Packet(p) => Some(p.datagram().clone()),
            _ => None,
        })
        .collect()
}

/// The first sequence number and count of every loss, plus every other report.
fn reports(out: &[MergeOutput<Vec<u8>>]) -> (Vec<(u16, u64)>, Vec<Damage>) {
    let mut losses = Vec::new();
    let mut damage = Vec::new();
    for o in out {
        match o {
            MergeOutput::Lost(l) => losses.push((l.first().get(), l.count())),
            MergeOutput::Damage(d) => damage.push(d.clone()),
            _ => {}
        }
    }
    (losses, damage)
}

fn source_minus(source: &[Vec<u8>], lost: &[usize]) -> Vec<Vec<u8>> {
    source
        .iter()
        .enumerate()
        .filter(|(i, _)| !lost.contains(i))
        .map(|(_, d)| d.clone())
        .collect()
}

fn single_losses(source: &[Vec<u8>], lost: &[usize]) -> Vec<(u16, u64)> {
    lost.iter().map(|&i| (seq(&source[i]), 1)).collect()
}

fn assert_merged_exactly(f: &Fixture, out: &[MergeOutput<Vec<u8>>]) {
    let (losses, damage) = reports(out);
    assert_eq!(losses, single_losses(&f.source, &LOST_ON_BOTH));
    assert!(damage.is_empty(), "{damage:?}");
    let merged = packets(out);
    let delivered_and_lost = merged.len() as u64 + losses.iter().map(|l| l.1).sum::<u64>();
    assert_eq!(delivered_and_lost, f.source.len() as u64);
    let expected = source_minus(&f.source, &LOST_ON_BOTH);
    assert_eq!(
        merged.iter().map(|d| seq(d)).collect::<Vec<_>>(),
        expected.iter().map(|d| seq(d)).collect::<Vec<_>>()
    );
    assert!(
        merged == expected,
        "merged stream must be the source minus the packets lost on both paths"
    );
}

#[test]
fn aligned_paths_merge_to_the_source_minus_the_double_losses() {
    let Some(f) = fixture() else { return };
    let mut arrivals = schedule(0, &f.a, 0);
    arrivals.extend(schedule(1, &f.b, 0));
    assert_merged_exactly(&f, &merge(class_a(), arrivals));
}

#[test]
fn path_b_late_by_the_class_maximum_still_merges_exactly() {
    let Some(f) = fixture() else { return };
    for (class, stream) in [
        (ReceiverClass::A, StreamClass::Sbr),
        (ReceiverClass::B, StreamClass::Sbr),
        (ReceiverClass::C, StreamClass::Sbr),
    ] {
        let bounds = MergeBounds::for_profile(Profile::Device, class, stream);
        let skew = bounds.max_skew.as_nanos() as u64;
        let mut arrivals = schedule(0, &f.a, 0);
        arrivals.extend(schedule(1, &f.b, skew));
        assert_merged_exactly(&f, &merge(bounds, arrivals));
        let mut arrivals = schedule(0, &f.a, skew);
        arrivals.extend(schedule(1, &f.b, 0));
        assert_merged_exactly(&f, &merge(bounds, arrivals));
    }
}

#[test]
fn path_b_late_beyond_the_class_maximum_fills_no_hole() {
    let Some(f) = fixture() else { return };
    let bounds = class_a();
    let beyond = bounds.max_skew.as_nanos() as u64 + PACKET_TIME + 1;
    let mut arrivals = schedule(0, &f.a, 0);
    arrivals.extend(schedule(1, &f.b, beyond));
    let out = merge(bounds, arrivals);
    let lost_on_a: Vec<usize> = (0..f.source.len()).filter(|i| i % 17 == 3).collect();
    assert_eq!(packets(&out), source_minus(&f.source, &lost_on_a));
    let (losses, damage) = reports(&out);
    assert_eq!(losses, single_losses(&f.source, &lost_on_a));
    assert_eq!(damage.len(), 1, "the out-of-class path is reported");
    assert_eq!(damage[0].what(), "RTP path");
}

#[test]
fn reordered_and_jittered_arrivals_merge_exactly() {
    let Some(f) = fixture() else { return };
    let jitter = |path: usize, packets: &[(usize, Vec<u8>)], base: u64| -> Vec<Arrival> {
        packets
            .iter()
            .map(|(i, d)| {
                let late = match i % 5 {
                    0 => 2 * PACKET_TIME + PACKET_TIME / 2,
                    3 => PACKET_TIME / 3,
                    _ => 0,
                };
                (*i as u64 * PACKET_TIME + base + late, path, d.clone())
            })
            .collect()
    };
    let mut arrivals = jitter(0, &f.a, 0);
    arrivals.extend(jitter(1, &f.b, 7 * PACKET_TIME));
    assert_merged_exactly(&f, &merge(class_a(), arrivals));
}

fn rewrite(d: &[u8], seq_offset: u16, ts_offset: u32) -> Vec<u8> {
    let new_seq = seq(d).wrapping_add(seq_offset).to_be_bytes();
    let new_ts = timestamp(d).wrapping_add(ts_offset).to_be_bytes();
    let mut d = d.to_vec();
    d[2..4].copy_from_slice(&new_seq);
    d[4..8].copy_from_slice(&new_ts);
    d
}

#[test]
fn sequence_and_timestamp_wraps_inside_the_stream_merge_exactly() {
    let Some(f) = fixture() else { return };
    let seq_offset = 0u16.wrapping_sub(seq(&f.source[700]));
    let ts_offset = 0u32.wrapping_sub(timestamp(&f.source[1_300]));
    let shift = |p: &[(usize, Vec<u8>)]| -> Vec<(usize, Vec<u8>)> {
        p.iter()
            .map(|(i, d)| (*i, rewrite(d, seq_offset, ts_offset)))
            .collect()
    };
    let source: Vec<Vec<u8>> = f
        .source
        .iter()
        .map(|d| rewrite(d, seq_offset, ts_offset))
        .collect();
    assert_eq!(seq(&source[700]), 0);
    assert_eq!(timestamp(&source[1_300]), 0);
    let shifted = Fixture {
        a: shift(&f.a),
        b: shift(&f.b),
        source,
    };
    let bounds = class_a();
    let skew = bounds.max_skew.as_nanos() as u64;
    let mut arrivals = schedule(0, &shifted.a, skew);
    arrivals.extend(schedule(1, &shifted.b, 0));
    assert_merged_exactly(&shifted, &merge(bounds, arrivals));
}

/// A real ST 2110-20 stream (ffmpeg's RFC 4175 sender: 106 packets per frame
/// share one timestamp, the sequence number wraps inside it) on two paths
/// with different losses, one path a third of a frame late.
#[test]
fn a_real_st_2110_20_stream_merges_exactly() {
    let Some(source) = datagrams(VIDEO) else {
        return;
    };
    let gap = 40 * MS / source.len() as u64;
    let lag = 13 * MS;
    let mut arrivals = Vec::new();
    for (i, d) in source.iter().enumerate() {
        if i % 11 != 4 {
            arrivals.push((i as u64 * gap, 0, d.clone()));
        }
        if i % 7 != 2 && i != 4 {
            arrivals.push((i as u64 * gap + lag, 1, d.clone()));
        }
    }
    let bounds = MergeBounds::for_stream(ReceiverClass::B, StreamClass::Sbr, MS * 1_000 / gap);
    let out = merge(bounds, arrivals);
    let both: Vec<usize> = (0..source.len())
        .filter(|i| i % 11 == 4 && (i % 7 == 2 || *i == 4))
        .collect();
    assert_eq!(both, [4, 37, 114, 191]);
    assert_eq!(reports(&out), (single_losses(&source, &both), Vec::new()));
    assert!(packets(&out) == source_minus(&source, &both));
}

/// Table 1 compliance of every preset: at the profile's packet rate, one
/// packet lost on both paths costs exactly one packet, for every class.
#[test]
fn every_preset_survives_a_double_loss_at_its_packet_rate() {
    for (profile, rate) in [
        (Profile::Embedded, PACKET_RATE_EMBEDDED),
        (Profile::Device, PACKET_RATE_DEVICE),
        (Profile::Server, PACKET_RATE_SERVER),
        (Profile::Headend, PACKET_RATE_HEADEND),
    ] {
        for (class, stream) in [
            (ReceiverClass::A, StreamClass::Sbr),
            (ReceiverClass::B, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Sbr),
            (ReceiverClass::C, StreamClass::Hbr),
            (ReceiverClass::D, StreamClass::Sbr),
        ] {
            let bounds = MergeBounds::for_profile(profile, class, stream);
            let total = bounds.max_held as u64 * 2 + 400;
            let lost = 200u64;
            let mut arrivals = Vec::new();
            for i in 0..total {
                if i == lost {
                    continue;
                }
                let t = i * 1_000_000_000 / rate;
                let d = packet(i as u16, (i as u32).wrapping_mul(6), SSRC, i);
                arrivals.push((t, 0, d.clone()));
                arrivals.push((t + 1, 1, d));
            }
            let out = merge(bounds, arrivals);
            let (losses, damage) = reports(&out);
            assert_eq!(losses, vec![(lost as u16, 1)], "{profile} {class} {stream}");
            if bounds.max_held > u16::MAX as usize {
                assert_eq!(
                    damage.iter().map(|d| d.what()).collect::<Vec<_>>(),
                    vec!["RTP copy ambiguous"],
                    "{profile} {class} {stream}"
                );
            } else {
                assert!(damage.is_empty(), "{profile} {class} {stream}: {damage:?}");
            }
            assert_eq!(packets(&out).len() as u64, total - 1);
        }
    }
}

/// RFC 3550 lets the timestamp jump while the sequence number continues: no
/// false loss, no drop, in every profile.
#[test]
fn a_timestamp_jump_with_continuous_sequence_numbers_loses_nothing() {
    for (profile, jump) in [
        (Profile::Embedded, 48 * 40_000),
        (Profile::Server, 48 * 40_000),
        (Profile::Headend, 48 * 40_000),
        (Profile::Server, 48 * 70_000),
    ] {
        let b = MergeBounds::for_profile(profile, ReceiverClass::A, StreamClass::Sbr);
        let mut arrivals = Vec::new();
        for i in 0..400u64 {
            let ts = (i as u32) * 48 + if i >= 200 { jump } else { 0 };
            let d = packet(i as u16, ts, SSRC, i);
            arrivals.push((i * MS, 0, d.clone()));
            arrivals.push((i * MS + 100 * US, 1, d));
        }
        let out = merge(b, arrivals);
        assert_eq!(reports(&out), (Vec::new(), Vec::new()), "{profile} +{jump}");
        assert_eq!(packets(&out).len(), 400);
    }
}

/// A packet of another SSRC is not spliced into the output, whether it comes
/// mid-stream on a class D receiver with 1 ms packets or first at startup.
#[test]
fn a_stray_packet_of_another_ssrc_is_never_spliced_in() {
    let cases = [
        (ReceiverClass::D, 200 * MS + 500 * US),
        (ReceiverClass::B, 0),
    ];
    for (class, stray_at) in cases {
        let b = MergeBounds::for_profile(Profile::Device, class, StreamClass::Sbr);
        let mut arrivals = vec![(stray_at, 1, packet(7, 7, SSRC + 1, 1_000_000))];
        for i in 0..400u64 {
            let d = packet(i as u16, (i as u32) * 48, SSRC, i);
            arrivals.push((1_000 + i * MS, 0, d.clone()));
            arrivals.push((1_000 + i * MS + 50 * US, 1, d));
        }
        let out = merge(b, arrivals);
        let delivered: Vec<u64> = packets(&out).iter().map(|d| index(d)).collect();
        assert_eq!(delivered, (0..400).collect::<Vec<_>>(), "{class}");
        let (losses, damage) = reports(&out);
        assert!(losses.is_empty());
        assert!(
            damage
                .iter()
                .all(|d| d.kind() != DamageKind::Resynchronised),
            "{damage:?}"
        );
    }
}

/// RTCP sharing the port (RFC 5761) is not media, even after a pause.
#[test]
fn rtcp_on_the_media_port_is_not_emitted() {
    let b = class_a();
    let mut arrivals = Vec::new();
    for i in 0..200u64 {
        let d = packet(i as u16, (i as u32) * 48, SSRC, i);
        let t = if i < 100 { i * MS } else { 60 * MS + i * MS };
        arrivals.push((t, 0, d.clone()));
        arrivals.push((t + US, 1, d));
    }
    let mut sr = vec![0x80, 200, 0, 6];
    sr.extend_from_slice(&SSRC.to_be_bytes());
    sr.extend_from_slice(&[0xAB; 20]);
    arrivals.push((150 * MS, 0, sr));
    let out = merge(b, arrivals);
    let delivered: Vec<u64> = packets(&out).iter().map(|d| index(d)).collect();
    assert_eq!(delivered, (0..200).collect::<Vec<_>>());
    let (losses, damage) = reports(&out);
    assert!(losses.is_empty());
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].what(), "RTCP packet");
}

/// A stale copy 30 000 packets behind, arriving during startup, does not
/// move the start back (no stale packet out, no false loss).
#[test]
fn a_stale_copy_at_startup_does_not_move_the_start() {
    let b = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Sbr);
    let mut arrivals = Vec::new();
    for i in 0..200u64 {
        let d = packet((1000 + i) as u16, (i as u32) * 48, SSRC, i);
        arrivals.push((i * MS, 0, d.clone()));
        arrivals.push((i * MS + US, 1, d));
    }
    arrivals.push((
        1_500 * US,
        1,
        packet(1000u16.wrapping_sub(30_000), 5, SSRC, 9_999_999),
    ));
    let out = merge(b, arrivals);
    let delivered: Vec<u64> = packets(&out).iter().map(|d| index(d)).collect();
    assert_eq!(delivered, (0..200).collect::<Vec<_>>());
    assert!(reports(&out).0.is_empty());
}

/// Video: `per_frame` packets share one timestamp (90 kHz, 60p), path B lags
/// `lag` packets at one packet per microsecond, class C HBR.
fn video(per_frame: u64, lag: u64, profile: Profile) -> Vec<MergeOutput<Vec<u8>>> {
    let b = MergeBounds::for_profile(profile, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(lag + 1));
    let n = 300_000u64;
    let mut arrivals = Vec::new();
    for i in 0..n {
        let ts = ((i / per_frame) as u32) * 1500;
        let d = packet(i as u16, ts, SSRC, i);
        if i != 5 && i != 150_003 {
            arrivals.push((i * US, 0, d.clone()));
        }
        if i != 90_000 {
            arrivals.push(((i + lag) * US, 1, d));
        }
    }
    merge(b, arrivals)
}

fn in_order_without_duplicates(out: &[MergeOutput<Vec<u8>>]) -> Vec<u64> {
    let delivered: Vec<u64> = packets(out).iter().map(|d| index(d)).collect();
    let bad: Vec<_> = delivered
        .windows(2)
        .filter(|w| w[0] >= w[1])
        .take(5)
        .collect();
    let losses = reports(out).0;
    assert!(
        bad.is_empty(),
        "out of order or duplicated: {bad:?} losses {:?}",
        &losses[..losses.len().min(5)]
    );
    delivered
}

#[test]
fn video_frames_short_of_a_quarter_of_the_space_merge_exactly_across_a_wide_window() {
    // 4 000 packets per frame: ST 2110-20 1080p.
    let out = video(4_000, 40_000, Profile::Server);
    assert_eq!(in_order_without_duplicates(&out).len(), 300_000);
    assert_eq!(reports(&out).0, Vec::new());
}

/// A frame of 40 000 packets with path B 40 000 packets behind: the frame
/// length plays no part, path B fills both of path A's holes.
#[test]
fn video_frames_of_any_length_merge_exactly_across_a_wide_window() {
    let out = video(40_000, 40_000, Profile::Server);
    assert_eq!(in_order_without_duplicates(&out).len(), 300_000);
    assert_eq!(reports(&out).0, Vec::new());
}

/// Path B is 50 000 packets behind, further than the 40 500-packet window,
/// and its sequence numbers read as 15 536 ahead: it is no part of the
/// stream. Each of path A's losses is reported, nothing is duplicated or
/// reordered, B's stale copies are never emitted, and B is reported.
#[test]
fn a_path_further_behind_than_the_window_is_reported_and_fills_no_hole() {
    let out = video(40_000, 50_000, Profile::Server);
    assert_eq!(in_order_without_duplicates(&out).len(), 300_000 - 2);
    let (losses, damage) = reports(&out);
    assert_eq!(losses, vec![(5, 1), (150_003u64 as u16, 1)]);
    assert!(!damage.is_empty());
    assert!(
        damage
            .iter()
            .all(|d| d.what() == "RTP path" || d.what() == "RTP path trial"),
        "{damage:?}"
    );
}

#[test]
fn video_frames_longer_than_half_the_space_merge_while_the_lag_is_shorter() {
    let out = video(80_000, 10_000, Profile::Headend);
    assert_eq!(in_order_without_duplicates(&out).len(), 300_000);
    assert_eq!(reports(&out).0, Vec::new());
}

/// Annex A: a window wider than half the sequence space. While a hole on
/// path A waits 40 000 packets for path B, path A's packets more than 32768
/// ahead of it look behind by sequence number alone, and path B's copies
/// look ahead; each path's own count places both. Each path also loses a
/// packet only the other path carries, inside that ambiguous range; the
/// sequence number and the timestamp both wrap, and the timestamp jumps
/// forward mid-stream (RFC 3550 §5.1).
#[test]
fn a_window_wider_than_half_the_sequence_space_merges_exactly() {
    const PACKETS: u64 = 100_000;
    const LAG: u64 = 40_000;
    const JUMP_AT: u64 = 60_000;
    const JUMP: u32 = 48 * 1_000_000;
    let at = |i: u64| {
        let jump = if i >= JUMP_AT { JUMP } else { 0 };
        packet(
            (i as u16).wrapping_add(60_000),
            ((i as u32) * 48)
                .wrapping_add(u32::MAX - 1_000_000)
                .wrapping_add(jump),
            SSRC,
            i,
        )
    };
    let lost_on_a = [3, 50_003];
    let lost_on_b = [36_000, 86_000];
    let mut arrivals = Vec::new();
    for i in 0..PACKETS {
        if !lost_on_a.contains(&i) {
            arrivals.push((i * US, 0, at(i)));
        }
        if !lost_on_b.contains(&i) {
            arrivals.push(((i + LAG) * US, 1, at(i)));
        }
    }
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(LAG + 1))
        .with_max_held(LAG as usize + 1);
    let out = merge(bounds, arrivals);
    assert_eq!(
        in_order_without_duplicates(&out),
        (0..PACKETS).collect::<Vec<_>>()
    );
    assert_eq!(reports(&out), (Vec::new(), Vec::new()));
}

/// B-frame timestamp order (presentation order differs from sequence order)
/// with a window wider than half the sequence space.
#[test]
fn reordered_timestamps_across_a_wide_window_merge_exactly() {
    let lag = 40_000u64;
    let b = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(lag + 1));
    let order = [0u64, 3, 1, 2];
    let mut arrivals = Vec::new();
    for i in 0..200_000u64 {
        let f = i / 2_000;
        let ts = ((f / 4 * 4 + order[(f % 4) as usize]) as u32) * 3000;
        let d = packet(i as u16, ts, SSRC, i);
        if i != 9 && i != 120_000 {
            arrivals.push((i * US, 0, d.clone()));
        }
        if i != 70_000 {
            arrivals.push(((i + lag) * US, 1, d));
        }
    }
    let out = merge(b, arrivals);
    assert_eq!(in_order_without_duplicates(&out).len(), 200_000);
    assert_eq!(reports(&out).0, Vec::new());
}

/// A hostile flood of random same-SSRC datagrams stays bounded and keeps
/// the accounting.
#[test]
fn a_flood_of_random_sequence_numbers_stays_bounded() {
    let b = MergeBounds::for_profile(Profile::Headend, ReceiverClass::C, StreamClass::Hbr);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut arrivals = Vec::new();
    for i in 0..200_000u64 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        arrivals.push((
            i * 100,
            (i & 1) as usize,
            packet(x as u16, (x >> 16) as u32, SSRC, i),
        ));
    }
    merge(b, arrivals);
}

/// Oracle: ffmpeg regenerates the signal the fixture was made from (its
/// PROVENANCE command) as raw s24be. The merger's output, its payloads
/// concatenated in the order it emitted them, must be that PCM with exactly
/// the five lost packets' samples missing.
#[test]
fn merged_l24_samples_match_ffmpeg_pcm() {
    let Some(f) = fixture() else { return };
    if !test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG") {
        return;
    }
    let out = test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg")).args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=2",
            "-ac",
            "2",
            "-flags",
            "+bitexact",
            "-f",
            "s24be",
            "-",
        ]),
        Duration::from_secs(60),
    )
    .expect("ffmpeg runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pcm = out.stdout;

    let mut arrivals = schedule(0, &f.a, 0);
    arrivals.extend(schedule(1, &f.b, 3 * PACKET_TIME));
    let merged: Vec<u8> = packets(&merge(class_a(), arrivals))
        .iter()
        .flat_map(|d| d[RTP_HEADER..].to_vec())
        .collect();
    let ts0 = timestamp(&f.source[0]);
    let mut expected = pcm.clone();
    for &i in LOST_ON_BOTH.iter().rev() {
        let at = timestamp(&f.source[i]).wrapping_sub(ts0) as usize * BYTES_PER_FRAME;
        expected.drain(at..at + f.source[i].len() - RTP_HEADER);
    }
    assert_eq!(merged.len(), expected.len());
    assert!(
        merged == expected,
        "merged samples differ from ffmpeg's PCM"
    );
}
