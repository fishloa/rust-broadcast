//! What `InputDegradation::ContinuityGap` means, per PID (ISO/IEC 13818-1
//! §2.4.3.3, ETSI TR 101 290 §5.2.1 check 1.4).
//!
//! The rules the streaming core implements, on payload-bearing non-null packets
//! only, per PID:
//!
//! * the counter advances by one per payload packet (`last + 1 mod 16`); a
//!   packet without payload (AFC `00`/`10`) neither advances nor is checked;
//! * ONE byte-identical repeat (PCR field excepted) with the same counter is a
//!   legal duplicate: no event, payload discarded;
//! * every further identical repeat is a fault, **one event per excess
//!   packet** (TR 101 290: "duplicate more than twice"). Before the fix the
//!   run state was reset by the first fault, so a run of N identical repeats
//!   reported only about N/2 events (alternating legal/illegal);
//! * a signalled `discontinuity_indicator` lets a jump through silently;
//! * the null PID `0x1FFF` is exempt;
//! * a same-counter packet that is NOT identical is a fault (`got == last`).
//!
//! The capture expectations were computed ONCE by an independent
//! pure-python walk over the raw bytes (not a dependency of this crate): per
//! PID, first packet seeds the state; counter == last with identical packet
//! bytes is a duplicate (first = legal, later = "repeat"); counter == last with
//! different bytes or counter != last+1 is a gap (unless the packet carries
//! `discontinuity_indicator`); no-payload and null packets skipped. The
//! expected count per PID is `gap + same-counter-different + repeated
//! duplicates`.
//!
//! * `ts/orf3-dvbs2-raw-zenith-tv.ts` (private): PID 0x1C90 (DSM-CC carousel)
//!   only: 118 first duplicates (legal, 0 events), 180 repeated duplicates, 7
//!   real gaps => 187 events, all on PID 0x1C90; PID 0x0C08 has 959 packets
//!   without payload and reports nothing; every other PID is clean.
//! * `ts/m6-single.ts` 879, `ts/france-tnt-dvbt-20s.ts` 139 (private),
//!   `ts/france-tnt-m6-eac3-zenith.ts` 2716 (private),
//!   `ts/hotbird-mhp-si.ts` 21 608 (private; PID 0x0690 carries the PCR - three PCR-only-different repeats are legal duplicates, the script masks the 6 PCR bytes like TS H.222.0 §2.4.3.3): see each
//!   test for the per-PID table.

use mpeg_ts::pid::Pid;
use std::collections::BTreeMap;
use transmux::pipeline::CodecConfig;
use transmux::{DemuxEvent, InputDegradation, StreamingTsDemux};

const TS: usize = 188;
/// Trailing null packets that let the resynchroniser lock (see [`gaps`]).
const PAD: usize = 8;

/// A 188-byte packet: `afc` is the 2-bit adaptation_field_control; with a
/// payload-less `afc == 2` the adaptation field fills the packet.
fn pkt(pid: u16, afc: u8, cc: u8, disc: bool, fill: u8) -> [u8; TS] {
    let mut p = [fill; TS];
    p[0] = 0x47;
    p[1] = ((pid >> 8) as u8) & 0x1F;
    p[2] = pid as u8;
    p[3] = (afc << 4) | (cc & 0x0F);
    match afc {
        2 => {
            p[4] = 183; // adaptation field fills the packet
            p[5] = if disc { 0x80 } else { 0 };
            for b in &mut p[6..] {
                *b = 0xFF;
            }
        }
        3 => {
            p[4] = 1; // flags byte only
            p[5] = if disc { 0x80 } else { 0 };
        }
        _ => {}
    }
    p
}

fn pay(pid: u16, cc: u8) -> [u8; TS] {
    pkt(pid, 1, cc, false, 0xAB)
}

/// `(pid, packet_index, expected, got)` for every continuity gap raised.
fn gaps(packets: &[[u8; TS]]) -> Vec<(u16, u64, u8, u8)> {
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
    for p in packets {
        d.feed(p).expect("valid timing");
    }
    // The resynchroniser needs a run of sync bytes after a packet before it
    // trusts it; trailing null packets (exempt from the check) give short
    // hand-built sequences that run without changing any packet index.
    for _ in 0..PAD {
        d.feed(&pay(0x1FFF, 0)).expect("valid timing");
    }
    d.finish().expect("valid timing");
    let mut out = Vec::new();
    while let Some(e) = d.poll_event() {
        if let DemuxEvent::InputDegraded {
            kind: InputDegradation::ContinuityGap { expected, got },
            provenance,
            ..
        } = e
        {
            out.push((
                provenance
                    .pid
                    .expect("TS provenance carries the PID")
                    .value(),
                provenance.packet_index.expect("packet index"),
                expected,
                got,
            ));
        }
    }
    out
}

#[test]
fn counting_up_is_clean_and_wraps() {
    let v: Vec<_> = (0..40).map(|i| pay(0x100, i)).collect();
    assert!(gaps(&v).is_empty());
}

#[test]
fn one_duplicate_is_legal() {
    let v = [pay(0x100, 0), pay(0x100, 1), pay(0x100, 1), pay(0x100, 2)];
    assert!(gaps(&v).is_empty());
}

#[test]
fn every_repeat_beyond_the_one_duplicate_is_a_fault() {
    // original + 5 identical repeats: repeat 1 is the legal duplicate, repeats
    // 2..=5 are four faults - one per packet, NOT alternating.
    let mut v = vec![pay(0x100, 0), pay(0x100, 1)];
    v.extend(std::iter::repeat_n(pay(0x100, 1), 5));
    v.push(pay(0x100, 2));
    assert_eq!(
        gaps(&v),
        vec![
            (0x100, 3, 2, 1),
            (0x100, 4, 2, 1),
            (0x100, 5, 2, 1),
            (0x100, 6, 2, 1)
        ]
    );
}

#[test]
fn run_state_resets_on_a_fresh_original() {
    // a new original re-arms the one legal duplicate.
    let v = [
        pay(0x100, 0),
        pay(0x100, 0),
        pay(0x100, 0), // fault
        pay(0x100, 1),
        pay(0x100, 1), // legal again
    ];
    assert_eq!(gaps(&v), vec![(0x100, 2, 1, 0)]);
}

#[test]
fn real_gap_reports_expected_and_got() {
    let v = [pay(0x100, 3), pay(0x100, 4), pay(0x100, 7), pay(0x100, 8)];
    assert_eq!(gaps(&v), vec![(0x100, 2, 5, 7)]);
}

#[test]
fn same_counter_different_bytes_is_a_fault() {
    let v = [
        pay(0x100, 3),
        pkt(0x100, 1, 3, false, 0xCD), // same CC, different payload
    ];
    assert_eq!(gaps(&v), vec![(0x100, 1, 4, 3)]);
}

#[test]
fn packets_without_payload_do_not_advance_or_get_checked() {
    let v = [
        pay(0x100, 0),
        pkt(0x100, 2, 0, false, 0), // AFC 10: CC stays 0, no payload
        pkt(0x100, 2, 0, false, 0), // repeated, byte-identical: not a "duplicate"
        pkt(0x100, 2, 9, false, 0), // junk counter: ignored without payload
        pay(0x100, 1),
    ];
    assert!(gaps(&v).is_empty());
}

#[test]
fn discontinuity_indicator_lets_a_jump_through() {
    let v = [
        pay(0x100, 0),
        pkt(0x100, 3, 9, true, 0x11), // signalled jump 0 -> 9
        pay(0x100, 10),               // continues from the new baseline
        pay(0x100, 12),               // unsignalled jump: fault
    ];
    assert_eq!(gaps(&v), vec![(0x100, 3, 11, 12)]);
}

#[test]
fn null_packets_are_exempt() {
    let v = [
        pay(0x1FFF, 0),
        pay(0x1FFF, 9),
        pay(0x1FFF, 9),
        pay(0x1FFF, 9),
    ];
    assert!(gaps(&v).is_empty());
}

#[test]
fn pids_are_tracked_independently_and_attributed() {
    let v = [
        pay(0x100, 0),
        pay(0x200, 5),
        pay(0x100, 1),
        pay(0x200, 9), // fault on 0x200 only
        pay(0x100, 2),
    ];
    assert_eq!(gaps(&v), vec![(0x200, 3, 6, 9)]);
}

#[test]
fn media_degraded_at_carries_the_pid_parallel_to_degraded() {
    let mut bytes = Vec::new();
    for p in [pay(0x100, 0), pay(0x100, 4), pay(0x200, 0), pay(0x200, 1)] {
        bytes.extend_from_slice(&p);
    }
    for _ in 0..PAD {
        bytes.extend_from_slice(&pay(0x1FFF, 0));
    }
    let media = test_harness::collect::media_from_ts(&bytes).unwrap();
    assert_eq!(media.degraded.len(), 1);
    assert_eq!(media.degraded_at.len(), media.degraded.len());
    assert_eq!(media.degraded_at[0].kind, media.degraded[0]);
    assert_eq!(
        media.degraded_at[0].provenance.pid,
        Some(Pid::from_const(0x100))
    );
    assert_eq!(media.degraded_at[0].provenance.packet_index, Some(1));
}

// ── real captures ──────────────────────────────────────────────────────────

fn per_pid(media: &test_harness::collect::Collected) -> BTreeMap<u16, usize> {
    let mut m = BTreeMap::new();
    for r in &media.degraded_at {
        if let InputDegradation::ContinuityGap { .. } = r.kind {
            *m.entry(r.provenance.pid.unwrap().value()).or_insert(0) += 1;
        }
    }
    m
}

fn expect(table: &[(u16, usize)]) -> BTreeMap<u16, usize> {
    table.iter().copied().collect()
}

#[test]
fn orf3_carousel_damage_is_all_on_pid_0x1c90() {
    let Some(path) = test_fixtures::require(
        "ts/orf3-dvbs2-raw-zenith-tv.ts",
        "ts_continuity_semantics orf3",
    ) else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    let media = test_harness::collect::media_from_ts(&bytes).unwrap();
    assert_eq!(per_pid(&media), expect(&[(0x1C90, 187)]));
    // 180 excess repeats (got == last) + 7 real gaps
    let repeats = media
        .degraded
        .iter()
        .filter(|k| {
            matches!(k, InputDegradation::ContinuityGap { expected, got }
                if (got.wrapping_add(1) & 0x0F) == *expected)
        })
        .count();
    assert_eq!(repeats, 180);
}

fn check_capture(rel: &str, total: usize, table: &[(u16, usize)]) {
    let Some(path) = test_fixtures::require(rel, "ts_continuity_semantics") else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    let media = test_harness::collect::media_from_ts(&bytes).unwrap();
    assert_eq!(per_pid(&media), expect(table), "{rel}");
    assert_eq!(per_pid(&media).values().sum::<usize>(), total, "{rel}");
}

#[test]
fn m6_single_matches_the_independent_count() {
    check_capture(
        "ts/m6-single.ts",
        879,
        &[
            (0x0064, 8),
            (0x0082, 321),
            (0x0083, 245),
            (0x0084, 225),
            (0x008C, 70),
            (0x00AA, 3),
            (0x00AB, 6),
            (0x00AC, 1),
        ],
    );
}

#[test]
fn france_tnt_dvbt_20s_matches_the_independent_count() {
    check_capture(
        "ts/france-tnt-dvbt-20s.ts",
        139,
        &[
            (0x0012, 2),
            (0x0078, 8),
            (0x0082, 9),
            (0x0083, 7),
            (0x0084, 8),
            (0x00C8, 2),
            (0x00DC, 10),
            (0x00E6, 5),
            (0x00E7, 5),
            (0x00E8, 5),
            (0x00FA, 1),
            (0x010F, 4),
            (0x01F4, 2),
            (0x0208, 8),
            (0x0212, 7),
            (0x0213, 7),
            (0x0258, 1),
            (0x026C, 10),
            (0x0276, 5),
            (0x0277, 5),
            (0x0278, 6),
            (0x028B, 1),
            (0x02BC, 2),
            (0x02D0, 10),
            (0x02DA, 9),
        ],
    );
}

#[test]
fn hotbird_mhp_si_matches_the_independent_count() {
    check_capture(
        "ts/hotbird-mhp-si.ts",
        21608,
        &[
            (0x0011, 1),
            (0x03AC, 1771),
            (0x03D4, 123),
            (0x03E8, 1924),
            (0x064A, 1835),
            (0x0654, 1836),
            (0x065E, 1810),
            (0x0686, 1744),
            (0x0690, 1837),
            (0x06C2, 1412),
            (0x06E0, 1796),
            (0x06EA, 1790),
            (0x06F4, 1800),
            (0x0712, 1929),
        ],
    );
}

#[test]
fn france_tnt_m6_eac3_zenith_matches_the_independent_count() {
    check_capture(
        "ts/france-tnt-m6-eac3-zenith.ts",
        2716,
        &[
            (0x0064, 8),
            (0x0078, 1837),
            (0x0082, 321),
            (0x0083, 245),
            (0x0084, 225),
            (0x008C, 70),
            (0x00AA, 3),
            (0x00AB, 6),
            (0x00AC, 1),
        ],
    );
}

#[test]
fn arte_live_matches_the_independent_count() {
    check_capture(
        "ts/live-channels/arte-8-mb.ts",
        2389,
        &[
            (0x0001, 8),
            (0x012C, 71),
            (0x0140, 1327),
            (0x014A, 263),
            (0x014B, 203),
            (0x014C, 280),
            (0x014D, 209),
            (0x0154, 11),
            (0x0155, 9),
            (0x0156, 8),
        ],
    );
}

#[test]
fn tf1_live_matches_the_independent_count() {
    check_capture(
        "ts/live-channels/tf-1-8-mb.ts",
        1874,
        &[
            (0x0064, 13),
            (0x0078, 1183),
            (0x0082, 227),
            (0x0083, 220),
            (0x0084, 171),
            (0x0096, 55),
            (0x0097, 5),
        ],
    );
}

#[test]
fn the_lossless_synthetic_fixture_has_no_continuity_gap_on_any_pid() {
    let bytes = test_fixtures::read("ts/lossless-synthetic.ts");
    let media = test_harness::collect::media_from_ts(&bytes).expect("demux");
    assert_eq!(per_pid(&media), BTreeMap::new());
}

const TSDUCK_LOG_MESSAGES: &str = "100000000";

fn tsduck_continuity_per_pid(path: &std::path::Path) -> BTreeMap<u16, usize> {
    let mut cmd = std::process::Command::new(test_fixtures::process::tool("tsp"));
    cmd.args(["--log-message-count", TSDUCK_LOG_MESSAGES, "-I", "file"])
        .arg(path)
        .args(["-P", "continuity", "-O", "drop"]);
    let out = test_fixtures::process::output_bounded(&mut cmd, std::time::Duration::from_secs(120))
        .expect("tsp runs");
    let text = String::from_utf8_lossy(&out.stderr);
    let mut m = BTreeMap::new();
    for line in text
        .lines()
        .filter(|l| l.contains("continuity: packet index"))
    {
        let pid = line
            .split("PID: 0x")
            .nth(1)
            .and_then(|r| r.split(|c: char| !c.is_ascii_hexdigit()).next())
            .and_then(|h| u16::from_str_radix(h, 16).ok())
            .expect("a PID in the tsp line");
        *m.entry(pid).or_insert(0) += 1;
    }
    m
}

#[test]
fn per_pid_gaps_equal_tsduck_continuity_on_every_capture() {
    if !test_fixtures::process::require_tool("tsp", "--version", "REQUIRE_TSDUCK_CONTINUITY_ORACLE")
    {
        return;
    }
    let mut checked = 0;
    for rel in [
        "ts/lossless-synthetic.ts",
        "ts/m6-single.ts",
        "ts/france-tnt-m6-eac3-zenith.ts",
        "ts/france-tnt-dvbt-20s.ts",
        "ts/live-channels/arte-8-mb.ts",
        "ts/live-channels/tf-1-8-mb.ts",
    ] {
        let Some(path) = test_fixtures::require(rel, "ts_continuity_semantics tsduck") else {
            continue;
        };
        let bytes = std::fs::read(&path).unwrap();
        let media = test_harness::collect::media_from_ts(&bytes).unwrap();
        assert_eq!(per_pid(&media), tsduck_continuity_per_pid(&path), "{rel}");
        checked += 1;
    }
    assert!(checked > 0);
}

const RAW_TS_LEN: usize = 188;

fn raw_pid(p: &[u8]) -> u16 {
    (((p[1] & 0x1F) as u16) << 8) | p[2] as u16
}

fn raw_payload_start(p: &[u8]) -> usize {
    match (p[3] >> 4) & 3 {
        3 => 5 + p[4] as usize,
        2 | 0 => RAW_TS_LEN,
        _ => 4,
    }
}

struct DegradationRun {
    samples: Vec<Vec<u8>>,
    degraded: usize,
}

fn run_degradation(ts: &[u8]) -> DegradationRun {
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
    d.feed(ts).expect("valid timing");
    d.finish().expect("valid timing");
    let mut video = None;
    let mut samples = Vec::new();
    let mut degraded = 0;
    while let Some(ev) = d.poll_event() {
        match ev {
            DemuxEvent::TrackAdded(s) if matches!(s.config, CodecConfig::Avc { .. }) => {
                video = Some(s.track_id)
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } if Some(track_id) == video => samples.push(sample.data.to_vec()),
            DemuxEvent::InputDegraded { .. } => degraded += 1,
            _ => {}
        }
    }
    DegradationRun { samples, degraded }
}

#[test]
fn scrambled_continuation_packet_is_not_delivered_as_clean_video() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let mut vpid = None;
    let mut target = None;
    let mut seen = 0;
    for (i, p) in ts.chunks_exact(RAW_TS_LEN).enumerate() {
        let at = raw_payload_start(p);
        let pusi = p[1] & 0x40 != 0;
        if pusi
            && at + 4 <= RAW_TS_LEN
            && p[at..at + 3] == [0, 0, 1]
            && (0xE0..0xF0).contains(&p[at + 3])
        {
            vpid.get_or_insert(raw_pid(p));
            if Some(raw_pid(p)) == vpid {
                seen += 1;
            }
        }
        if seen >= 4 && !pusi && Some(raw_pid(p)) == vpid && at < RAW_TS_LEN - 16 {
            target = Some(i);
            break;
        }
    }
    let target = target.expect("a video continuation packet");
    let base = run_degradation(&ts);

    let mut bad = ts.clone();
    let p = &mut bad[target * RAW_TS_LEN..(target + 1) * RAW_TS_LEN];
    let at = raw_payload_start(p);
    p[3] |= 0x80;
    for b in &mut p[at..] {
        *b ^= 0x55;
    }
    let got = run_degradation(&bad);

    let corrupt_clean = got
        .samples
        .iter()
        .filter(|s| !base.samples.contains(s))
        .count();
    assert!(
        corrupt_clean == 0 || got.degraded > base.degraded,
        "{corrupt_clean} video sample(s) built from a scrambled packet were delivered as clean (degraded events {} vs baseline {})",
        got.degraded,
        base.degraded
    );
}

fn video_pes_packet_ranges(ts: &[u8]) -> (u16, Vec<Vec<usize>>) {
    let mut vpid = None;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, p) in ts.chunks_exact(RAW_TS_LEN).enumerate() {
        let pusi = p[1] & 0x40 != 0;
        let at = raw_payload_start(p);
        if pusi
            && at + 4 <= RAW_TS_LEN
            && p[at..at + 3] == [0, 0, 1]
            && (0xE0..0xF0).contains(&p[at + 3])
        {
            vpid.get_or_insert(raw_pid(p));
        }
        if Some(raw_pid(p)) == vpid {
            if pusi {
                groups.push(vec![i]);
            } else if let Some(g) = groups.last_mut() {
                g.push(i);
            }
        }
    }
    (vpid.expect("video raw_pid"), groups)
}

fn without(ts: &[u8], drop: usize) -> Vec<u8> {
    ts.chunks_exact(RAW_TS_LEN)
        .enumerate()
        .filter(|(i, _)| *i != drop)
        .flat_map(|(_, p)| p.iter().copied())
        .collect()
}

fn video_sample_lens(ts: &[u8]) -> Vec<usize> {
    let media = test_harness::collect::media_from_ts(ts).expect("demux");
    let v = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("avc track");
    v.samples.iter().map(|s| s.data.len()).collect()
}

#[test]
fn lost_last_packet_of_a_video_pes_does_not_yield_a_truncated_clean_sample() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let (_, groups) = video_pes_packet_ranges(&ts);
    let k = groups
        .iter()
        .enumerate()
        .skip(3)
        .find(|(_, g)| g.len() >= 3)
        .map(|(k, _)| k)
        .expect("a multi-packet video PES");
    let g = &groups[k];

    let base = video_sample_lens(&ts);
    let mid = video_sample_lens(&without(&ts, g[1]));
    let tail = video_sample_lens(&without(&ts, *g.last().unwrap()));

    assert_eq!(
        mid.len() + 1,
        base.len(),
        "control: a mid-PES loss drops the damaged access unit"
    );
    assert!(
        tail.len() < base.len() || tail.iter().all(|l| base.contains(l)),
        "tail loss: {} samples vs {} baseline; lengths {:?} include a truncated sample not in {:?}",
        tail.len(),
        base.len(),
        tail,
        base
    );
}
