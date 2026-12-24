//! Which access units a loss costs (#5141): every packet, adjacent pair and
//! adjacent triple of the real RTP captures dropped in turn, then random loss,
//! reordering and duplication.
//!
//! The ground truth is the wire: this file groups the packets itself by
//! timestamp, reads their NAL units with its own reader, and checks those against
//! the encoder's elementary stream where the repository has it. The expectation
//! for each run is worked out from the packet positions, never from a run of the
//! code under test.
#![cfg(feature = "std")]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use broadcast_core::damage::Damage;
use broadcast_core::ids::TrackId;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::rtp_sdp::sdp_track;
use transmux::{RtpLossEvent, RtpStreamDepacketiser, RtpStreamTrack};

const TRACK: TrackId = TrackId::new(1);
const RTP_HEADER: usize = 12;

struct Unit {
    timestamp: u32,
    packets: std::ops::Range<usize>,
    nals: Vec<Vec<u8>>,
    data: Vec<u8>,
    is_sync: bool,
}

struct Capture {
    name: &'static str,
    kind: RtpMediaKind,
    config: CodecConfig,
    packets: Vec<Vec<u8>>,
    units: Vec<Unit>,
    unit_of: Vec<usize>,
}

fn is_marked(packet: &[u8]) -> bool {
    packet[1] & 0x80 != 0
}

fn sequence(packet: &[u8]) -> u16 {
    u16::from_be_bytes([packet[2], packet[3]])
}

fn timestamp(packet: &[u8]) -> u32 {
    u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]])
}

fn sized_nals(mut body: &[u8]) -> Vec<Vec<u8>> {
    let mut nals = Vec::new();
    while !body.is_empty() {
        let len = usize::from(u16::from_be_bytes([body[0], body[1]]));
        nals.push(body[2..2 + len].to_vec());
        body = &body[2 + len..];
    }
    nals
}

fn nals_on_the_wire(kind: RtpMediaKind, packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut nals: Vec<Vec<u8>> = Vec::new();
    for payload in packets.iter().map(|p| &p[RTP_HEADER..]) {
        let (fragment_type, aggregate_type, packet_type, header) = match kind {
            RtpMediaKind::H265 => (49, 48, (payload[0] >> 1) & 0x3F, 2),
            _ => (28, 24, payload[0] & 0x1F, 1),
        };
        if packet_type == aggregate_type {
            nals.extend(sized_nals(&payload[header..]));
        } else if packet_type == fragment_type {
            let fu = payload[header];
            if fu & 0x80 != 0 {
                nals.push(match kind {
                    RtpMediaKind::H265 => {
                        vec![(payload[0] & 0x81) | ((fu & 0x3F) << 1), payload[1]]
                    }
                    _ => vec![(payload[0] & 0xE0) | (fu & 0x1F)],
                });
            }
            nals.last_mut()
                .expect("the capture has every start fragment")
                .extend_from_slice(&payload[header + 1..]);
        } else {
            nals.push(payload.to_vec());
        }
    }
    nals
}

fn is_slice(kind: RtpMediaKind, nal: &[u8]) -> bool {
    match kind {
        RtpMediaKind::H265 => (nal[0] >> 1) & 0x3F < 32,
        _ => matches!(nal[0] & 0x1F, 1..=5),
    }
}

fn is_sync_slice(kind: RtpMediaKind, nal: &[u8]) -> bool {
    match kind {
        RtpMediaKind::H265 => (16..24).contains(&((nal[0] >> 1) & 0x3F)),
        _ => nal[0] & 0x1F == 5,
    }
}

fn load(name: &'static str, kind: RtpMediaKind) -> Option<Capture> {
    let dump = test_fixtures::require_bytes(&format!("rtp/{name}.rtpdump"), "rtp_loss_matrix")?;
    let sdp = test_fixtures::require_bytes(&format!("rtp/{name}.sdp"), "rtp_loss_matrix")?;
    let media = rtsp_runtime::sdp::SdpDescription::parse(&String::from_utf8(sdp).expect("utf-8"))
        .expect("parse sdp")
        .medias
        .remove(0);
    let config = sdp_track(&media).expect("a playable track").config;
    let packets = sized_nals(&dump);
    let mut units: Vec<Unit> = Vec::new();
    let mut unit_of = Vec::new();
    let mut at = 0;
    while at < packets.len() {
        let ts = timestamp(&packets[at]);
        let len = packets[at..]
            .iter()
            .take_while(|p| timestamp(p) == ts)
            .count();
        let of_unit = &packets[at..at + len];
        assert!(is_marked(&of_unit[len - 1]));
        assert!(of_unit[..len - 1].iter().all(|p| !is_marked(p)));
        let nals = nals_on_the_wire(kind, of_unit);
        let mut data = Vec::new();
        for nal in &nals {
            data.extend_from_slice(&u32::try_from(nal.len()).expect("len").to_be_bytes());
            data.extend_from_slice(nal);
        }
        unit_of.extend(std::iter::repeat_n(units.len(), len));
        units.push(Unit {
            timestamp: ts,
            packets: at..at + len,
            is_sync: nals.iter().any(|nal| is_sync_slice(kind, nal)),
            nals,
            data,
        });
        at += len;
    }
    let distinct: HashSet<u32> = units.iter().map(|u| u.timestamp).collect();
    assert_eq!(distinct.len(), units.len());
    assert!(
        packets
            .windows(2)
            .all(|w| sequence(&w[1]) == sequence(&w[0]).wrapping_add(1))
    );
    Some(Capture {
        name,
        kind,
        config,
        packets,
        units,
        unit_of,
    })
}

fn captures() -> Vec<Capture> {
    [
        ("hevc/ffmpeg-hevc-bframes", RtpMediaKind::H265),
        ("hevc/gpac-hevc-bframes", RtpMediaKind::H265),
        ("ippp", RtpMediaKind::H264),
        ("ibbbp-pyramid", RtpMediaKind::H264),
        ("ibbbp-nopyramid", RtpMediaKind::H264),
    ]
    .into_iter()
    .filter_map(|(name, kind)| load(name, kind))
    .collect()
}

/// The units this file reads off the wire are the encoder's: their slices are
/// the elementary stream's, each used once.
#[test]
fn the_ground_truth_is_the_encoders_stream() {
    let annex_b = |bytes: &[u8]| {
        let mut starts = Vec::new();
        for at in 0..bytes.len().saturating_sub(2) {
            if bytes[at..at + 3] == [0, 0, 1] {
                starts.push(at);
            }
        }
        starts
            .iter()
            .enumerate()
            .map(|(n, &start)| {
                let end = starts.get(n + 1).copied().unwrap_or(bytes.len());
                let mut nal = &bytes[start + 3..end];
                while let [head @ .., 0] = nal {
                    nal = head;
                }
                nal.to_vec()
            })
            .collect::<HashSet<_>>()
    };
    for capture in captures() {
        let source: HashSet<Vec<u8>> = match capture.name {
            "ibbbp-pyramid" => {
                let ts = test_fixtures::require_bytes("rtp/ibbbp-pyramid.ts", "rtp_loss_matrix")
                    .expect("the sidecar of a capture that loaded");
                test_harness::collect::media_from_ts(ts.as_slice())
                    .expect("demux")
                    .tracks[0]
                    .samples
                    .iter()
                    .flat_map(|s| {
                        let mut nals = Vec::new();
                        let mut rest = s.data.as_ref();
                        while let [a, b, c, d, tail @ ..] = rest {
                            let len = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
                            nals.push(tail[..len].to_vec());
                            rest = &tail[len..];
                        }
                        nals
                    })
                    .collect()
            }
            name if name.starts_with("hevc/") => annex_b(
                &test_fixtures::require_bytes("rtp/hevc/source.hevc", "rtp_loss_matrix")
                    .expect("the sidecar of a capture that loaded"),
            ),
            _ => continue,
        };
        for unit in &capture.units {
            for nal in unit.nals.iter().filter(|n| is_slice(capture.kind, n)) {
                assert!(source.contains(nal), "{}: {}", capture.name, unit.timestamp);
            }
        }
    }
}

/// What the packets that arrive leave to be known, from their positions alone.
struct Truth {
    /// Units no lost packet belonged to and that must come back.
    whole: BTreeSet<usize>,
    /// Units no lost packet belonged to whose start cannot be shown.
    unknown: BTreeSet<usize>,
    /// Units that lost a packet and had one arrive.
    damaged: BTreeSet<usize>,
    /// The first unit, when it lost only packets before the first one received
    /// and what is left of it could itself be a whole unit.
    undetectable: Option<usize>,
    /// Lost packets that have a received one on each side.
    inner_losses: Vec<usize>,
}

/// `arrived[n]`: whether packet `n` is used. Packets before the first one used
/// count as lost.
fn truth(capture: &Capture, arrived: &[bool]) -> Truth {
    let mut truth = Truth {
        whole: BTreeSet::new(),
        unknown: BTreeSet::new(),
        damaged: BTreeSet::new(),
        undetectable: None,
        inner_losses: Vec::new(),
    };
    let first = arrived.iter().position(|a| *a);
    let last = arrived.iter().rposition(|a| *a);
    let (Some(first), Some(last)) = (first, last) else {
        return truth;
    };
    truth.inner_losses = (first..last).filter(|&n| !arrived[n]).collect();
    for (n, unit) in capture.units.iter().enumerate() {
        let got = unit.packets.clone().filter(|&p| arrived[p]).count();
        if got == 0 {
            continue;
        }
        if got < unit.packets.len() {
            let only_before = unit.packets.clone().all(|p| arrived[p] == (p >= first));
            let payload = &capture.packets[first][RTP_HEADER..];
            let could_start = match capture.kind {
                RtpMediaKind::H265 => (payload[0] >> 1) & 0x3F != 49 || payload[2] & 0x80 != 0,
                _ => payload[0] & 0x1F != 28 || payload[1] & 0x80 != 0,
            };
            // The end of the last unit is only missed once a marker was seen.
            if only_before && unit.packets.contains(&first) && could_start {
                truth.undetectable = Some(n);
            } else {
                truth.damaged.insert(n);
            }
            continue;
        }
        let start = unit.packets.start;
        if start == first || arrived[start - 1] {
            truth.whole.insert(n);
            continue;
        }
        let lost = (0..start).rev().take_while(|&p| !arrived[p]).count();
        let before = start - lost;
        let cut_unit_was_open =
            before > first && capture.unit_of[before - 1] == capture.unit_of[start - 1];
        let marker_seen = (first..before).any(|p| arrived[p] && is_marked(&capture.packets[p]));
        let contradiction = (first..before).any(|p| {
            p > first
                && arrived[p]
                && arrived[p - 1]
                && capture.unit_of[p] != capture.unit_of[p - 1]
                && !is_marked(&capture.packets[p - 1])
        });
        assert!(!contradiction, "the captures mark every unit");
        if lost == 1 && cut_unit_was_open && marker_seen {
            truth.whole.insert(n);
        } else {
            truth.unknown.insert(n);
        }
    }
    truth
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    runs: usize,
    /// Units emitted with other bytes than the source's, and how many of those
    /// were marked sync.
    corrupt: usize,
    corrupt_sync: usize,
    /// The same for a first unit whose loss nothing on the wire shows.
    undetectable: usize,
    /// Whole units, known to be whole, that did not come back.
    missing: usize,
    /// Whole units dropped because their start may be lost.
    unknown: usize,
    /// Units emitted though their start may be lost (they happened to be whole).
    unproven: usize,
    /// Units that lost a packet, or were dropped, without a report.
    unreported: usize,
    /// Reports about a unit that was emitted.
    false_reports: usize,
    wrong_sync: usize,
    bad_dts: usize,
}

struct Outcome {
    /// `(timestamp, bytes, sync)` in emission order.
    units: Vec<(u32, Vec<u8>, bool)>,
    /// Timestamps of units reported as dropped.
    dropped: BTreeSet<u32>,
    /// Packets inside a reported gap.
    in_gaps: BTreeSet<usize>,
}

impl Tally {
    fn add(&mut self, capture: &Capture, arrived: &[bool], outcome: &Outcome) {
        self.runs += 1;
        let truth = truth(capture, arrived);
        let by_timestamp: BTreeMap<u32, usize> = capture
            .units
            .iter()
            .enumerate()
            .map(|(n, u)| (u.timestamp, n))
            .collect();
        let mut emitted = BTreeSet::new();
        for (ts, data, is_sync) in &outcome.units {
            let n = by_timestamp[ts];
            assert!(emitted.insert(n), "{}: unit {n} came twice", capture.name);
            let unit = &capture.units[n];
            if *data != unit.data {
                if truth.undetectable == Some(n) {
                    self.undetectable += 1;
                } else {
                    self.corrupt += 1;
                    self.corrupt_sync += usize::from(*is_sync);
                }
            }
            self.wrong_sync += usize::from(*is_sync != unit.is_sync);
            self.unproven += usize::from(truth.unknown.contains(&n));
            self.false_reports += usize::from(outcome.dropped.contains(ts));
        }
        self.missing += truth.whole.difference(&emitted).count();
        for &n in truth.unknown.union(&truth.damaged) {
            if !emitted.contains(&n) {
                self.unknown += usize::from(truth.unknown.contains(&n));
                self.unreported +=
                    usize::from(!outcome.dropped.contains(&capture.units[n].timestamp));
            }
        }
        self.unreported += truth
            .inner_losses
            .iter()
            .filter(|n| !outcome.in_gaps.contains(n))
            .count();
    }
}

fn stream(capture: &Capture, order: &[usize], tally: &mut Tally) -> Outcome {
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            capture.kind,
            capture.config.clone(),
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        test_harness::collect::rtp_limits(),
    );
    let mut samples = Vec::new();
    for &n in order {
        samples.extend(depack.push(TRACK, &capture.packets[n]).expect("push"));
    }
    samples.extend(depack.flush(TRACK).expect("flush"));
    let mut outcome = Outcome {
        units: Vec::new(),
        dropped: BTreeSet::new(),
        in_gaps: BTreeSet::new(),
    };
    let mut last_dts = i64::MIN;
    for sample in &samples {
        let timing = sample.timing.expect("timed");
        let (dts, pts) = (timing.dts().expect("dts"), timing.pts().expect("pts"));
        tally.bad_dts += usize::from(dts < last_dts || dts > pts);
        last_dts = dts;
        outcome.units.push((
            u32::try_from(pts).expect("the first timestamp window"),
            sample.data.to_vec(),
            sample.flags.is_sync,
        ));
    }
    let base = sequence(&capture.packets[0]);
    while let Some(event) = depack.poll_loss_event() {
        match event {
            RtpLossEvent::SequenceGap { expected, got, .. } => {
                let from = usize::from(expected.wrapping_sub(base));
                let to = usize::from(got.wrapping_sub(base));
                outcome.in_gaps.extend(from..to);
            }
            RtpLossEvent::DroppedAccessUnit { pts, .. } => {
                let ts = u32::try_from(pts).expect("the first timestamp window");
                assert!(outcome.dropped.insert(ts), "unit {ts} reported twice");
            }
            _ => {}
        }
    }
    outcome
}

/// The whole-buffer `reassemble_reporting` of the capture's format.
fn whole_buffer(capture: &Capture, order: &[usize]) -> Outcome {
    let packets: Vec<Vec<u8>> = order.iter().map(|&n| capture.packets[n].clone()).collect();
    let prefixed = |nals: &[Vec<u8>]| {
        nals.iter()
            .flat_map(|nal| {
                let mut out = u32::try_from(nal.len())
                    .expect("len")
                    .to_be_bytes()
                    .to_vec();
                out.extend_from_slice(nal);
                out
            })
            .collect::<Vec<u8>>()
    };
    let (units, damage): (Vec<_>, Vec<Damage>) = match capture.kind {
        RtpMediaKind::H265 => {
            let r = rtp_packet::payload::h265::reassemble_reporting(&packets).expect("reassemble");
            let units = r.units.iter();
            (
                units
                    .map(|u| (u.timestamp, prefixed(&u.nals), u.is_sync))
                    .collect(),
                r.damage,
            )
        }
        _ => {
            let r = rtp_packet::payload::h264::reassemble_reporting(&packets).expect("reassemble");
            let units = r.units.iter();
            (
                units
                    .map(|u| (u.timestamp, prefixed(&u.nals), u.is_sync))
                    .collect(),
                r.damage,
            )
        }
    };
    let mut outcome = Outcome {
        units,
        dropped: BTreeSet::new(),
        in_gaps: BTreeSet::new(),
    };
    for report in &damage {
        let at = usize::try_from(report.location().ordinal().expect("placed")).expect("index");
        if at > 0 {
            outcome.in_gaps.extend(order[at - 1] + 1..order[at]);
        }
        if let Some(time) = report.location().media_time() {
            let ts = u32::try_from(time.start()).expect("a raw timestamp");
            assert!(outcome.dropped.insert(ts), "unit {ts} reported twice");
        }
    }
    outcome
}

fn without(capture: &Capture, lost: std::ops::Range<usize>) -> (Vec<usize>, Vec<bool>) {
    let arrived: Vec<bool> = (0..capture.packets.len())
        .map(|n| !lost.contains(&n))
        .collect();
    let order = (0..arrived.len()).filter(|&n| arrived[n]).collect();
    (order, arrived)
}

/// `(capture, whole units given up as unknown when 1, 2 or 3 packets are lost
/// together)`, summed over every position.
///
/// One packet: each single-packet unit followed by another (the lost packet
/// could as well be the start of the next: 1, 0, 158, 134 and 134 of them),
/// plus the last packet of the capture's first unit, lost before any marker has
/// shown that this stream marks its unit ends.
///
/// Two or three packets: every unit but the first, once, when the loss ends
/// right before it: nothing says whether it had an earlier packet.
const UNKNOWN: [(&str, [usize; 3]); 5] = [
    ("hevc/ffmpeg-hevc-bframes", [2, 74, 74]),
    ("hevc/gpac-hevc-bframes", [1, 74, 74]),
    ("ippp", [159, 179, 179]),
    ("ibbbp-pyramid", [135, 179, 179]),
    ("ibbbp-nopyramid", [135, 179, 179]),
];

/// The one loss nothing on the wire shows: the first packet of the capture,
/// parameter sets in an aggregation packet of their own.
const UNDETECTABLE: [(&str, [usize; 3]); 5] = [
    ("hevc/ffmpeg-hevc-bframes", [1, 0, 0]),
    ("hevc/gpac-hevc-bframes", [0, 0, 0]),
    ("ippp", [1, 0, 0]),
    ("ibbbp-pyramid", [1, 0, 0]),
    ("ibbbp-nopyramid", [1, 0, 0]),
];

fn pinned(table: &[(&str, [usize; 3])], capture: &Capture, lost: usize) -> usize {
    table
        .iter()
        .find(|(name, _)| *name == capture.name)
        .expect("every capture is pinned")
        .1[lost - 1]
}

fn every_adjacent_loss(run: impl Fn(&Capture, &[usize], &mut Tally) -> Outcome, what: &str) {
    let mut failures = Vec::new();
    for capture in captures() {
        for lost in 1..=3 {
            let mut tally = Tally::default();
            for at in 0..=capture.packets.len() - lost {
                let (order, arrived) = without(&capture, at..at + lost);
                let outcome = run(&capture, &order, &mut tally);
                tally.add(&capture, &arrived, &outcome);
            }
            println!("{what} {} x{lost}: {tally:?}", capture.name);
            let want = Tally {
                runs: capture.packets.len() + 1 - lost,
                unknown: pinned(&UNKNOWN, &capture, lost),
                undetectable: pinned(&UNDETECTABLE, &capture, lost),
                ..Tally::default()
            };
            if tally != want {
                failures.push((capture.name, lost));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn every_adjacent_loss_costs_the_stream_only_what_it_must() {
    every_adjacent_loss(stream, "stream");
}

#[test]
fn every_adjacent_loss_costs_the_whole_buffer_reader_the_same() {
    every_adjacent_loss(|capture, order, _| whole_buffer(capture, order), "buffer");
}

/// A 64-bit linear congruential generator, so a failing seed reproduces.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).expect("31 bits") % bound
    }
}

/// Loss in runs of one to three, each packet delayed by up to eight places (the
/// reorder buffer holds sixteen), and duplicates, all at random.
#[test]
fn random_loss_reordering_and_duplicates_cost_only_what_they_must() {
    const SEEDS: u64 = 150;
    const DELAY: usize = 8;
    let (mut total, mut late_starts) = (Tally::default(), 0);
    let captures = captures();
    for capture in &captures {
        for seed in 0..SEEDS {
            let mut random = Random(seed);
            let count = capture.packets.len();
            let mut arrived = vec![true; count];
            for _ in 0..random.below(6) {
                let at = random.below(count);
                let end = (at + 1 + random.below(3)).min(count);
                arrived[at..end].fill(false);
            }
            // Often lose something in the last packets, resolved at flush only.
            if seed % 3 == 0 {
                arrived[count - 1 - random.below(12)] = false;
            }
            let mut arrivals: Vec<(usize, usize)> = Vec::new();
            for n in (0..count).filter(|&n| arrived[n]) {
                arrivals.push((n + random.below(DELAY), n));
                if random.below(10) == 0 {
                    arrivals.push((n + random.below(2 * DELAY), n));
                }
            }
            arrivals.sort_by_key(|&(when, _)| when);
            let order: Vec<usize> = arrivals.into_iter().map(|(_, n)| n).collect();
            // Reception starts at the first packet to arrive; one from before it
            // is of no use.
            let start = order[0];
            late_starts += usize::from(arrived[..start].iter().any(|a| *a));
            arrived[..start].fill(false);
            let mut tally = Tally::default();
            let outcome = stream(capture, &order, &mut tally);
            tally.add(capture, &arrived, &outcome);
            let bad = Tally {
                runs: 1,
                unknown: tally.unknown,
                undetectable: 0,
                ..Tally::default()
            };
            if tally != bad {
                println!("{} seed {seed}: {tally:?}", capture.name);
            }
            total.runs += 1;
            total.corrupt += tally.corrupt;
            total.corrupt_sync += tally.corrupt_sync;
            total.undetectable += tally.undetectable;
            total.missing += tally.missing;
            total.unknown += tally.unknown;
            total.unproven += tally.unproven;
            total.unreported += tally.unreported;
            total.false_reports += tally.false_reports;
            total.wrong_sync += tally.wrong_sync;
            total.bad_dts += tally.bad_dts;
        }
    }
    println!("random: {total:?}, {late_starts} late starts");
    assert!(late_starts > 0 && total.unknown > 0);
    let want = Tally {
        runs: captures.len() * usize::try_from(SEEDS).expect("small"),
        unknown: total.unknown,
        undetectable: total.undetectable,
        ..Tally::default()
    };
    assert_eq!(total, want);
}

/// Without parameter sets in the SDP the reorder depth and frame period come
/// from the in-band ones: the decode and presentation times are the ones the
/// SDP's own sets give, from the first access unit on.
#[test]
fn in_band_parameter_sets_give_the_stated_timing() {
    let times = |capture: &Capture, config: &CodecConfig, from: usize| {
        let mut depack = RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TRACK,
                capture.kind,
                config.clone(),
                transmux::VIDEO_CLOCK_TIMESCALE,
            )],
            test_harness::collect::rtp_limits(),
        );
        let mut samples = Vec::new();
        for packet in &capture.packets[capture.units[from].packets.start..] {
            samples.extend(depack.push(TRACK, packet).expect("push"));
        }
        samples.extend(depack.flush(TRACK).expect("flush"));
        samples
            .iter()
            .map(|s| s.timing.expect("timed"))
            .map(|t| (t.dts().expect("dts"), t.pts().expect("pts")))
            .collect::<Vec<_>>()
    };
    for capture in captures() {
        let encoding = match capture.kind {
            RtpMediaKind::H265 => "H265",
            _ => "H264",
        };
        let pending = config_without_parameter_sets(encoding);
        if capture.name.contains("gpac") {
            continue; // Its parameter sets are in the SDP only.
        }
        let want = times(&capture, &capture.config, 0);
        let got = times(&capture, &pending, 0);
        let late = got.iter().filter(|(dts, pts)| dts > pts).count();
        assert_eq!(late, 0, "{}: dts > pts", capture.name);
        assert_eq!(got, want, "{}", capture.name);

        // Joined before the second picture that brings the sets.
        let second = (1..capture.units.len())
            .find(|&n| capture.units[n].nals.len() > 1)
            .expect("a second IDR or IRAP picture");
        for joined_at in [1, second / 2, second - 3] {
            let got = times(&capture, &pending, joined_at);
            assert_eq!(got.len(), capture.units.len() - joined_at);
            assert!(got.windows(2).all(|w| w[0].0 < w[1].0), "{}", capture.name);
            assert!(
                got[second - joined_at..].iter().all(|(d, p)| d <= p),
                "{} joined at {joined_at}: {:?}",
                capture.name,
                &got[second - joined_at..][..12]
            );
        }
    }
}

/// An encoder that chooses its B-frames opens a quiet scene with a run of
/// P-frames: the captured stream with the B-frames of its first GOP left out and
/// the packets renumbered. The start shows no reordering, so only the in-band
/// SPS says how deep it goes.
#[test]
fn reordering_that_starts_late_is_known_from_the_in_band_sps() {
    const FIRST_GOP: usize = 40;
    for capture in captures() {
        if !capture.units[0]
            .nals
            .iter()
            .any(|nal| !is_slice(capture.kind, nal))
            || capture.name == "ippp"
        {
            continue;
        }
        let mut newest = None;
        let mut packets = Vec::new();
        for (n, unit) in capture.units.iter().enumerate() {
            let forward = newest.is_none_or(|newest| unit.timestamp > newest);
            if forward || n >= FIRST_GOP {
                newest = newest.max(Some(unit.timestamp));
                for packet in &capture.packets[unit.packets.clone()] {
                    let mut packet = packet.clone();
                    let number = u16::try_from(packets.len()).expect("short");
                    packet[2..4].copy_from_slice(&number.to_be_bytes());
                    packets.push(packet);
                }
            }
        }
        let encoding = match capture.kind {
            RtpMediaKind::H265 => "H265",
            _ => "H264",
        };
        let mut depack = RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TRACK,
                capture.kind,
                config_without_parameter_sets(encoding),
                transmux::VIDEO_CLOCK_TIMESCALE,
            )],
            test_harness::collect::rtp_limits(),
        );
        let mut samples = Vec::new();
        for packet in &packets {
            samples.extend(depack.push(TRACK, packet).expect("push"));
        }
        samples.extend(depack.flush(TRACK).expect("flush"));
        let late = samples
            .iter()
            .map(|s| s.timing.expect("timed"))
            .filter(|t| t.dts() > t.pts())
            .count();
        assert_eq!(late, 0, "{}: samples with dts > pts", capture.name);
    }
}

fn config_without_parameter_sets(encoding: &str) -> CodecConfig {
    let sdp = format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 {encoding}/90000\r\n"
    );
    let media = rtsp_runtime::sdp::SdpDescription::parse(&sdp)
        .expect("parse sdp")
        .medias
        .remove(0);
    let config = sdp_track(&media).expect("a playable track").config;
    assert!(!transmux::video_config_is_complete(&config));
    config
}

/// A synthetic H.264 packet; `first` states `first_mb_in_slice` 0.
fn slice(seq: u16, ts: u32, marker: bool, first: bool) -> Vec<u8> {
    from_source(1, seq, ts, marker, first)
}

fn from_source(ssrc: u32, seq: u16, ts: u32, marker: bool, first: bool) -> Vec<u8> {
    let mut packet = vec![0x80, if marker { 0xE0 } else { 0x60 }];
    packet.extend_from_slice(&seq.to_be_bytes());
    packet.extend_from_slice(&ts.to_be_bytes());
    packet.extend_from_slice(&ssrc.to_be_bytes());
    packet.extend_from_slice(&[0x65, if first { 0x88 } else { 0x08 }, seq.to_be_bytes()[1]]);
    packet
}

fn synthetic(reorder_depth: usize, max_au_bytes: usize) -> RtpStreamDepacketiser {
    RtpStreamDepacketiser::new(
        vec![
            RtpStreamTrack::new(
                TRACK,
                RtpMediaKind::H264,
                config_without_parameter_sets("H264"),
                transmux::VIDEO_CLOCK_TIMESCALE,
            )
            .with_reorder_depth(reorder_depth),
        ],
        test_harness::collect::rtp_limits().with_max_au_bytes(max_au_bytes),
    )
}

/// The timestamps emitted and the timestamps reported dropped. A packet the
/// depacketiser refuses is an error the caller continues past.
fn timestamps(mut depack: RtpStreamDepacketiser, packets: &[Vec<u8>]) -> (Vec<i64>, Vec<i64>) {
    let mut samples = Vec::new();
    for packet in packets {
        samples.extend(depack.push(TRACK, packet).unwrap_or_default());
    }
    samples.extend(depack.flush(TRACK).expect("flush"));
    let mut dropped = Vec::new();
    while let Some(event) = depack.poll_loss_event() {
        if let RtpLossEvent::DroppedAccessUnit { pts, .. } = event {
            dropped.push(pts);
        }
    }
    let emitted = samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.pts()).expect("pts"))
        .collect();
    (emitted, dropped)
}

const ROOMY: usize = 1 << 20;

/// The timestamp of a dropped unit still gives the only whole one its duration.
#[test]
fn the_only_whole_unit_before_a_cut_one_is_emitted() {
    let packets = [slice(0, 0, true, true), slice(1, 3000, false, true)];
    assert_eq!(
        timestamps(synthetic(4, ROOMY), &packets),
        (vec![0], vec![3000])
    );
}

/// A packet cut short in transit still shows its marker, and past four octets
/// its sequence number: set, it ended its unit and the next one is whole.
#[test]
fn a_packet_that_arrives_cut_short_still_says_whether_it_ended_its_unit() {
    let whole = |tail: &[u8]| {
        vec![
            slice(0, 0, true, true),
            slice(1, 3000, false, true),
            slice(2, 3000, false, false),
            tail.to_vec(),
            slice(4, 6000, true, true),
            slice(5, 9000, true, true),
        ]
    };
    let ended = slice(3, 3000, true, false);
    let began = slice(3, 6000, false, true);
    for len in [2, 4, 11] {
        let both = (vec![0, 6000, 9000], vec![3000]);
        assert_eq!(timestamps(synthetic(4, ROOMY), &whole(&ended[..len])), both);
        let neither = (vec![0, 9000], vec![3000, 6000]);
        assert_eq!(
            timestamps(synthetic(4, ROOMY), &whole(&began[..len])),
            neither,
            "a clear marker, {len} octets"
        );
    }
    // Two packets missing, the last of them cut short: only its own number shows
    // that it is the one before the next unit.
    let two_lost = |cut: Vec<u8>| {
        let mut packets = whole(&cut);
        packets.remove(2);
        timestamps(synthetic(4, ROOMY), &packets)
    };
    assert_eq!(
        two_lost(ended[..4].to_vec()),
        (vec![0, 6000, 9000], vec![3000])
    );
    assert_eq!(
        two_lost(ended[..2].to_vec()),
        (vec![0, 9000], vec![3000, 6000])
    );
}

#[test]
fn a_source_that_ends_inside_a_unit_does_not_deliver_it() {
    let packets = [
        from_source(1, 0, 0, true, true),
        from_source(1, 1, 3000, false, true),
        from_source(2, 700, 6000, false, true),
        from_source(2, 701, 6000, true, false),
        from_source(3, 90, 9000, false, false),
        from_source(3, 91, 9000, true, false),
        from_source(3, 92, 12_000, true, true),
    ];
    assert_eq!(
        timestamps(synthetic(4, ROOMY), &packets),
        (vec![0, 6000, 12_000], vec![3000, 9000]),
        "3000 lost its end with its source, 9000 was joined inside"
    );
}

/// RFC 3550 §A.1 discards the packet that announces a renumbering, so the unit
/// it began cannot be delivered; one it ended, or a unit of its own, costs the
/// next one nothing.
#[test]
fn a_renumbered_source_does_not_begin_with_a_beheaded_unit() {
    let before = [0u16, 1, 2, 3].map(|n| slice(5000 + n, u32::from(n) * 3000, true, true));
    let after = |first_ts: u32, first_marker: bool| {
        let mut packets = before.to_vec();
        packets.extend([
            slice(9, first_ts, first_marker, true),
            slice(10, 90_000, true, true),
            slice(11, 93_000, true, true),
        ]);
        timestamps(synthetic(4, ROOMY), &packets)
    };
    assert_eq!(
        after(90_000, false),
        (vec![0, 3000, 6000, 9000, 93_000], vec![90_000])
    );
    assert_eq!(
        after(87_000, true),
        (vec![0, 3000, 6000, 9000, 90_000, 93_000], vec![])
    );
    assert_eq!(
        after(87_000, false),
        (vec![0, 3000, 6000, 9000, 90_000, 93_000], vec![])
    );
}

/// The rest of a unit that outgrew the caller's bound is not a unit of its own,
/// and packets released in the same call are not lost with the error.
#[test]
fn a_unit_over_the_bound_takes_its_rest_and_nothing_else() {
    let bound = 2 * slice(0, 0, false, true).len();
    let in_order = [
        slice(0, 0, true, true),
        slice(1, 3000, false, true),
        slice(2, 3000, false, false),
        slice(3, 3000, false, true),
        slice(4, 3000, true, true),
        slice(5, 6000, true, true),
        slice(6, 9000, true, true),
    ];
    let want = (vec![0, 6000, 9000], vec![]);
    assert_eq!(timestamps(synthetic(8, bound), &in_order), want);
    // Packet 1 last: it releases the other five at once.
    let mut late = in_order.to_vec();
    let first = late.remove(1);
    late.push(first);
    assert_eq!(timestamps(synthetic(8, bound), &late), want);
}

/// A packet from before the first one received shows that the first unit lacks
/// its start, if it is of that unit.
#[test]
fn a_late_packet_from_before_the_first_shows_the_first_unit_is_beheaded() {
    let run = |late: Vec<u8>| {
        let packets = [
            slice(10, 3000, false, true),
            late,
            slice(11, 3000, true, false),
            slice(12, 6000, true, true),
            slice(13, 9000, true, true),
        ];
        timestamps(synthetic(4, ROOMY), &packets)
    };
    assert_eq!(
        run(slice(9, 3000, false, true)),
        (vec![6000, 9000], vec![3000])
    );
    assert_eq!(
        run(slice(9, 0, true, true)),
        (vec![3000, 6000, 9000], vec![])
    );
    let duplicate = slice(10, 3000, false, true);
    assert_eq!(run(duplicate), (vec![3000, 6000, 9000], vec![]));
}

/// An AAC packet of whole access units depends on no other, so one lost packet
/// costs one packet's audio.
#[test]
fn a_lost_aac_packet_does_not_cost_the_next_one() {
    let packets: Vec<Vec<u8>> = (0u8..6)
        .filter(|n| *n != 2)
        .map(|n| {
            let mut packet = vec![0x80, 0xE1, 0, n];
            packet.extend_from_slice(&(u32::from(n) * 1024).to_be_bytes());
            packet.extend_from_slice(&[0, 0, 0, 1, 0, 16, 0, 2 << 3, n, n]);
            packet
        })
        .collect();
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\na=fmtp:97 streamtype=5; mode=AAC-hbr; config=1190; sizeLength=13; indexLength=3; indexDeltaLength=3\r\n";
    let media = rtsp_runtime::sdp::SdpDescription::parse(sdp)
        .expect("parse sdp")
        .medias
        .remove(0);
    let track = sdp_track(&media).expect("a playable track");
    let depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            RtpMediaKind::Aac,
            track.config,
            track.clock_rate,
        )],
        test_harness::collect::rtp_limits(),
    );
    assert_eq!(
        timestamps(depack, &packets),
        (vec![0, 1024, 3072, 4096, 5120], vec![])
    );
}
