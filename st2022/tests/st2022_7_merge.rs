//! ST 2022-7 seamless merge over two paths derived from a real RTP stream.
//!
//! `private/fixtures/rtp/st2022-7/path-{a,b}.dgrams` are the 2062-packet
//! ffmpeg L24 stream `rtp/st2110-audio/l24-48k-st-2ch-1ms.dgrams` with path A
//! missing every index `% 17 == 3` and path B every index `% 23 == 5`; both
//! miss indices 258, 649, 1040, 1431 and 1822. The files carry no timing, so
//! each test lays them on an arrival schedule (1 ms per packet, the stream's
//! packet time) with the skew, reordering and wraps it needs.

use std::process::Command;
use std::time::Duration;

use broadcast_core::damage::Damage;
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const SOURCE: &str = "rtp/st2110-audio/l24-48k-st-2ch-1ms.dgrams";
const PATH_A: &str = "rtp/st2022-7/path-a.dgrams";
const PATH_B: &str = "rtp/st2022-7/path-b.dgrams";
const LOST_ON_BOTH: [usize; 5] = [258, 649, 1040, 1431, 1822];
const RTP_HEADER: usize = 12;
const PACKET_TIME_US: u64 = 1_000;
const BYTES_PER_FRAME: usize = 6;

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

/// One arrival: when, on which path, which datagram.
type Arrival = (u64, usize, Vec<u8>);

/// Feed arrivals in time order (ties in input order), calling `on_deadline`
/// whenever a wait expires before the next arrival, then finish.
fn merge(bounds: MergeBounds, mut arrivals: Vec<Arrival>) -> Vec<MergeOutput<Vec<u8>>> {
    arrivals.sort_by_key(|(t, _, _)| *t);
    let mut m = SeamlessMerger::new(2, bounds).unwrap();
    let mut out = Vec::new();
    for (t, path, d) in arrivals {
        let now = Instant::from_micros(t);
        while let Some(due) = m.next_deadline().filter(|due| *due <= now) {
            m.on_deadline(due).unwrap();
            out.extend(std::iter::from_fn(|| m.poll()));
        }
        m.feed((PathId::new(path), d), now).unwrap();
        out.extend(std::iter::from_fn(|| m.poll()));
    }
    m.finish().unwrap();
    out.extend(std::iter::from_fn(|| m.poll()));
    out
}

fn schedule(path: usize, packets: &[(usize, Vec<u8>)], delay_us: u64) -> Vec<Arrival> {
    packets
        .iter()
        .map(|(i, d)| (*i as u64 * PACKET_TIME_US + delay_us, path, d.clone()))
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
    let merged: Vec<u16> = packets(out).iter().map(|d| seq(d)).collect();
    let expected = source_minus(&f.source, &LOST_ON_BOTH);
    assert_eq!(merged, expected.iter().map(|d| seq(d)).collect::<Vec<_>>());
    assert!(
        packets(out) == expected,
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
        let skew = u64::try_from(bounds.max_skew.as_micros()).unwrap();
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
    let beyond = u64::try_from(bounds.max_skew.as_micros()).unwrap() + 2 * PACKET_TIME_US;
    let mut arrivals = schedule(0, &f.a, 0);
    arrivals.extend(schedule(1, &f.b, beyond));
    let out = merge(bounds, arrivals);
    let lost_on_a: Vec<usize> = (0..f.source.len()).filter(|i| i % 17 == 3).collect();
    assert_eq!(packets(&out), source_minus(&f.source, &lost_on_a));
    let (losses, damage) = reports(&out);
    assert_eq!(losses, single_losses(&f.source, &lost_on_a));
    assert!(damage.is_empty(), "late copies are not damage: {damage:?}");
}

#[test]
fn reordered_and_jittered_arrivals_merge_exactly() {
    let Some(f) = fixture() else { return };
    let jitter = |path: usize, packets: &[(usize, Vec<u8>)], base: u64| -> Vec<Arrival> {
        packets
            .iter()
            .map(|(i, d)| {
                let late = match i % 5 {
                    0 => 2 * PACKET_TIME_US + PACKET_TIME_US / 2,
                    3 => PACKET_TIME_US / 3,
                    _ => 0,
                };
                (*i as u64 * PACKET_TIME_US + base + late, path, d.clone())
            })
            .collect()
    };
    let mut arrivals = jitter(0, &f.a, 0);
    arrivals.extend(jitter(1, &f.b, 7 * PACKET_TIME_US));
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
    let skew = u64::try_from(bounds.max_skew.as_micros()).unwrap();
    let mut arrivals = schedule(0, &shifted.a, skew);
    arrivals.extend(schedule(1, &shifted.b, 0));
    assert_merged_exactly(&shifted, &merge(bounds, arrivals));
}

/// Annex A: a window wider than half the sequence space. While a hole on
/// path A waits 40 000 packets for path B, path A's packets more than 32768
/// ahead of it look behind by sequence number alone, and path B's stale
/// copies look ahead; the RTP timestamp places both. Each path also loses a
/// packet only the other path carries, inside that ambiguous range.
#[test]
fn a_window_wider_than_half_the_sequence_space_matches_by_timestamp() {
    const PACKETS: usize = 100_000;
    const LAG: u64 = 40_000;
    const STEP: u32 = 48;
    let packet = |i: usize| {
        let mut d = vec![0x80, 97];
        d.extend_from_slice(&(i as u16).wrapping_add(60_000).to_be_bytes());
        d.extend_from_slice(
            &((i as u32) * STEP)
                .wrapping_add(u32::MAX - 1_000_000)
                .to_be_bytes(),
        );
        d.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        d.extend_from_slice(&(i as u64).to_be_bytes());
        d
    };
    let lost_on_a = [3, 50_003];
    let lost_on_b = [36_000, 86_000];
    let mut arrivals = Vec::new();
    for i in 0..PACKETS {
        if !lost_on_a.contains(&i) {
            arrivals.push((i as u64, 0, packet(i)));
        }
        if !lost_on_b.contains(&i) {
            arrivals.push((i as u64 + LAG, 1, packet(i)));
        }
    }
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::C, StreamClass::Hbr)
        .with_max_skew(Duration::from_micros(LAG + 1));
    assert!(bounds.max_held >= 1 << 15);
    let out = merge(bounds, arrivals);
    let merged = packets(&out);
    assert_eq!(merged.len(), PACKETS);
    assert!(
        merged.iter().enumerate().all(|(i, d)| *d == packet(i)),
        "every packet must be the right one, never a stale copy a wrap away"
    );
    assert_eq!(reports(&out), (Vec::new(), Vec::new()));
}

/// Independent check of the payload: ffmpeg regenerates the source signal
/// the fixture was made from (its PROVENANCE command) as raw s24be, and every
/// merged L24 payload must equal it at the offset its RTP timestamp names,
/// with exactly the five lost packets' frames missing.
#[test]
fn merged_l24_samples_match_ffmpeg_pcm() {
    let Some(f) = fixture() else { return };
    if !test_fixtures::process::tool_available("ffmpeg", "-version") {
        eprintln!("merged_l24_samples_match_ffmpeg_pcm: SKIPPED - ffmpeg not on PATH");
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
    arrivals.extend(schedule(1, &f.b, 3 * PACKET_TIME_US));
    let merged = packets(&merge(class_a(), arrivals));
    let ts0 = timestamp(&f.source[0]);
    let mut covered = vec![false; pcm.len()];
    for d in &merged {
        let payload = &d[RTP_HEADER..];
        let at = timestamp(d).wrapping_sub(ts0) as usize * BYTES_PER_FRAME;
        assert_eq!(
            &pcm[at..at + payload.len()],
            payload,
            "samples at byte {at}"
        );
        covered[at..at + payload.len()]
            .iter_mut()
            .for_each(|c| *c = true);
    }
    let missing = covered.iter().filter(|c| !**c).count();
    let lost_bytes: usize = LOST_ON_BOTH
        .iter()
        .map(|&i| f.source[i].len() - RTP_HEADER)
        .sum();
    assert_eq!(missing, lost_bytes);
}
