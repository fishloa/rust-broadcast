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

use broadcast_core::damage::{Damage, Severity};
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
    Some(capture_of(name, kind, config, packets))
}

fn capture_of(
    name: &'static str,
    kind: RtpMediaKind,
    config: CodecConfig,
    packets: Vec<Vec<u8>>,
) -> Capture {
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
        unit_of.extend(std::iter::repeat_n(units.len(), len));
        units.push(Unit {
            timestamp: ts,
            packets: at..at + len,
            is_sync: nals.iter().any(|nal| is_sync_slice(kind, nal)),
            nals,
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
    Capture {
        name,
        kind,
        config,
        packets,
        units,
        unit_of,
    }
}

/// An H.264 elementary stream of four slices a picture, which none of the
/// captures has, put one NAL unit to a packet; as it is, or with an access unit
/// delimiter in front of each picture.
fn sliced(name: &'static str, delimited: bool) -> Capture {
    const DELIMITER: [u8; 2] = [0x09, 0xF0];
    const FRAME_TICKS: usize = 9000;
    let is_a_slice = |nal: &[u8]| is_slice(RtpMediaKind::H264, nal);
    let stream = test_fixtures::read("crypto/sample-aes-h264/clear.h264");
    let mut pictures: Vec<Vec<Vec<u8>>> = Vec::new();
    for nal in broadcast_bitstream::annexb::iter_annexb_nals(&stream) {
        // A slice's first bit is set when it is its picture's first.
        let after_a_slice = pictures
            .last()
            .and_then(|nals| nals.last())
            .is_none_or(|last| is_a_slice(last));
        if after_a_slice && (!is_a_slice(nal) || nal[1] & 0x80 != 0) {
            pictures.push(match delimited {
                true => vec![DELIMITER.to_vec()],
                false => Vec::new(),
            });
        }
        pictures.last_mut().expect("a picture").push(nal.to_vec());
    }
    let mut packets: Vec<Vec<u8>> = Vec::new();
    for (picture, nals) in pictures.iter().enumerate() {
        let slices = nals.iter().filter(|nal| is_a_slice(nal)).count();
        assert_eq!(slices, 4, "premise: four slices a picture");
        let time = u32::try_from((picture + 1) * FRAME_TICKS).expect("short");
        for (n, nal) in nals.iter().enumerate() {
            let number = u16::try_from(packets.len()).expect("short");
            let mut packet = vec![0x80, if n + 1 == nals.len() { 0xE0 } else { 0x60 }];
            packet.extend_from_slice(&number.to_be_bytes());
            packet.extend_from_slice(&time.to_be_bytes());
            packet.extend_from_slice(&[0, 0, 0, 1]);
            packet.extend_from_slice(nal);
            packets.push(packet);
        }
    }
    let mut config = config_without_parameter_sets("H264");
    let first = transmux::Sample::new(
        length_prefixed(&pictures[0]),
        Some(0),
        Some(0),
        Some(1),
        true,
    )
    .expect("sample");
    assert!(transmux::complete_avc_config(&mut config, &first));
    capture_of(name, RtpMediaKind::H264, config, packets)
}

/// The captures, and the sliced stream.
fn sources() -> Vec<Capture> {
    let mut sources = captures();
    sources.push(sliced("sliced", false));
    sources.push(sliced("sliced-delimited", true));
    sources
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

/// How a unit must come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    /// Whole, without a report.
    Whole,
    /// Whole, reported: a loss before it may have been its own.
    Unproven,
    /// From this packet on, reported: every slice arrived, and only NAL units
    /// before the first one are missing.
    From(usize),
    /// As `From`, but before the first packet of all, where nothing shows it.
    Unseen(usize),
    /// Not at all, and named: a slice, or part of one, is missing.
    Dropped,
}

/// Whether `packet` starts at a NAL unit, not inside a fragmented one.
fn starts_a_nal(kind: RtpMediaKind, packet: &[u8]) -> bool {
    let payload = &packet[RTP_HEADER..];
    match kind {
        RtpMediaKind::H265 => (payload[0] >> 1) & 0x3F != 49 || payload[2] & 0x80 != 0,
        _ => payload[0] & 0x1F != 28 || payload[1] & 0x80 != 0,
    }
}

/// What must come of each unit that had a packet arrive, from the packet
/// positions alone, and the lost packets that have a received one on each side.
/// `arrived[n]`: whether packet `n` is used; those before the first one used
/// count as lost.
fn truth(capture: &Capture, arrived: &[bool]) -> (BTreeMap<usize, Want>, Vec<usize>) {
    let mut wants = BTreeMap::new();
    let first = arrived.iter().position(|a| *a);
    let last = arrived.iter().rposition(|a| *a);
    let (Some(first), Some(last)) = (first, last) else {
        return (wants, Vec::new());
    };
    for (n, unit) in capture.units.iter().enumerate() {
        let Some(from) = unit.packets.clone().find(|&p| arrived[p]) else {
            continue;
        };
        let start = unit.packets.start;
        let slices = |nals: &[Vec<u8>]| -> Vec<Vec<u8>> {
            let slices = nals.iter().filter(|nal| is_slice(capture.kind, nal));
            slices.cloned().collect()
        };
        let want = if !(from..unit.packets.end).all(|p| arrived[p]) {
            Want::Dropped
        } else if from > start {
            let rest = &capture.packets[from..unit.packets.end];
            let has_every_slice = starts_a_nal(capture.kind, &rest[0])
                && slices(&nals_on_the_wire(capture.kind, rest)) == slices(&unit.nals);
            match has_every_slice {
                true if from == first => Want::Unseen(from),
                true => Want::From(from),
                false => Want::Dropped,
            }
        } else if start == first
            || arrived[start - 1]
            || (capture.kind == RtpMediaKind::H264 && unit.nals[0][0] & 0x1F == 9)
        {
            Want::Whole
        } else {
            let lost = (0..start).rev().take_while(|&p| !arrived[p]).count();
            let before = start - lost;
            let cut_unit_was_open =
                before > first && capture.unit_of[before - 1] == capture.unit_of[start - 1];
            let marker_seen = (first..before).any(|p| arrived[p] && is_marked(&capture.packets[p]));
            if lost == 1 && cut_unit_was_open && marker_seen {
                Want::Whole
            } else {
                Want::Unproven
            }
        };
        wants.insert(n, want);
    }
    let inner = (first..last).filter(|&n| !arrived[n]).collect();
    (wants, inner)
}

fn length_prefixed(nals: &[Vec<u8>]) -> Vec<u8> {
    nals.iter()
        .flat_map(|nal| {
            let mut out = u32::try_from(nal.len())
                .expect("len")
                .to_be_bytes()
                .to_vec();
            out.extend_from_slice(nal);
            out
        })
        .collect()
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tally {
    runs: usize,
    /// Units no lost packet belonged to that did not come back.
    whole_lost: usize,
    /// Units that lost only what precedes their first slice, and came back so.
    without_prefix: usize,
    /// The same, not coming back.
    without_prefix_lost: usize,
    /// Units emitted that are neither the source's nor the source's less its
    /// leading non-slice NAL units.
    corrupt: usize,
    /// Units emitted whole with a report that their start is unproven.
    unproven: usize,
    /// Units without their prefix because the capture's own first packet went:
    /// nothing shows it.
    unseen: usize,
    /// Units dropped, or delivered with an unproven start, and not named; and
    /// lost packets in no reported gap.
    unreported: usize,
    /// Reports that contradict what came of the unit.
    false_reports: usize,
    wrong_sync: usize,
    bad_dts: usize,
}

struct Outcome {
    /// `(timestamp, bytes, sync)` in emission order.
    units: Vec<(u32, Vec<u8>, bool)>,
    /// Timestamps of units reported as dropped.
    dropped: BTreeSet<u32>,
    /// Timestamps of units reported as delivered with an unproven start.
    unproven: BTreeSet<u32>,
    /// Whether the reader knows only the parameter sets a unit brings itself.
    own_sets_only: bool,
    /// Packets inside a reported gap.
    in_gaps: BTreeSet<usize>,
}

impl Tally {
    fn add(&mut self, capture: &Capture, arrived: &[bool], outcome: &Outcome) {
        self.runs += 1;
        let (wants, inner_losses) = truth(capture, arrived);
        let mut emitted: BTreeMap<u32, (&[u8], bool)> = BTreeMap::new();
        for (ts, data, is_sync) in &outcome.units {
            let twice = emitted.insert(*ts, (data, *is_sync));
            assert!(twice.is_none(), "{}: {ts} came twice", capture.name);
        }
        for (&n, &want) in &wants {
            let unit = &capture.units[n];
            let ts = unit.timestamp;
            let (dropped, unproven) = (
                outcome.dropped.contains(&ts),
                outcome.unproven.contains(&ts),
            );
            let Some((data, is_sync)) = emitted.remove(&ts) else {
                match want {
                    Want::Whole | Want::Unproven => self.whole_lost += 1,
                    Want::From(_) | Want::Unseen(_) => self.without_prefix_lost += 1,
                    Want::Dropped => {}
                }
                self.unreported += usize::from(!dropped);
                self.false_reports += usize::from(unproven);
                continue;
            };
            self.false_reports += usize::from(dropped);
            let nals = match want {
                Want::From(at) | Want::Unseen(at) => {
                    nals_on_the_wire(capture.kind, &capture.packets[at..unit.packets.end])
                }
                _ => unit.nals.clone(),
            };
            if want == Want::Dropped || data != length_prefixed(&nals) {
                self.corrupt += 1;
                continue;
            }
            match want {
                Want::From(_) => self.without_prefix += 1,
                Want::Unseen(_) => self.unseen += 1,
                Want::Unproven => self.unproven += 1,
                Want::Whole | Want::Dropped => {}
            }
            let reported = matches!(want, Want::From(_) | Want::Unproven);
            self.unreported += usize::from(reported && !unproven);
            // A late packet can show what `Unseen` says nothing shows.
            let silent = want == Want::Whole;
            self.false_reports += usize::from(silent && unproven);
            // Every set the captures use is in their SDP, and never changes.
            let kinds: BTreeSet<u8> = nals.iter().map(|nal| nal[0]).collect();
            let brings_sets = match capture.kind {
                RtpMediaKind::H265 => [0x40, 0x42, 0x44].iter().all(|kind| kinds.contains(kind)),
                _ => [7, 8]
                    .iter()
                    .all(|kind| kinds.iter().any(|octet| octet & 0x1F == *kind)),
            };
            let can_start = !unproven || !outcome.own_sets_only || brings_sets;
            self.wrong_sync += usize::from(is_sync != (unit.is_sync && can_start));
        }
        self.corrupt += emitted.len();
        self.unreported += inner_losses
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
        unproven: BTreeSet::new(),
        own_sets_only: false,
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
            RtpLossEvent::UnprovenAccessUnitStart { pts, .. } => {
                let ts = u32::try_from(pts).expect("the first timestamp window");
                assert!(outcome.unproven.insert(ts), "unit {ts} reported twice");
            }
            _ => {}
        }
    }
    outcome
}

/// The whole-buffer `reassemble_reporting` of the capture's format.
fn whole_buffer(capture: &Capture, order: &[usize]) -> Outcome {
    let packets: Vec<Vec<u8>> = order.iter().map(|&n| capture.packets[n].clone()).collect();
    let (units, damage): (Vec<_>, Vec<Damage>) = match capture.kind {
        RtpMediaKind::H265 => {
            let r = rtp_packet::payload::h265::reassemble_reporting(&packets).expect("reassemble");
            let units = r.units.iter();
            (
                units
                    .map(|u| (u.timestamp, length_prefixed(&u.nals), u.is_sync))
                    .collect(),
                r.damage,
            )
        }
        _ => {
            let r = rtp_packet::payload::h264::reassemble_reporting(&packets).expect("reassemble");
            let units = r.units.iter();
            (
                units
                    .map(|u| (u.timestamp, length_prefixed(&u.nals), u.is_sync))
                    .collect(),
                r.damage,
            )
        }
    };
    let mut outcome = Outcome {
        units,
        dropped: BTreeSet::new(),
        unproven: BTreeSet::new(),
        own_sets_only: true,
        in_gaps: BTreeSet::new(),
    };
    for report in &damage {
        let at = usize::try_from(report.location().ordinal().expect("placed")).expect("index");
        if at > 0 {
            outcome.in_gaps.extend(order[at - 1] + 1..order[at]);
        }
        if let Some(time) = report.location().media_time() {
            let ts = u32::try_from(time.start()).expect("a raw timestamp");
            let named = match report.severity() {
                Severity::Informational => &mut outcome.unproven,
                _ => &mut outcome.dropped,
            };
            assert!(named.insert(ts), "unit {ts} reported twice");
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

/// `(capture, whole units reported as unproven when 1, 2 or 3 packets are lost
/// together)`, summed over every position.
///
/// One packet: each single-packet unit followed by another (the lost packet
/// could as well be the start of the next: 1, 0, 158, 134 and 134 of them),
/// plus the last packet of the capture's first unit, lost before any marker has
/// shown that this stream marks its unit ends.
///
/// Two or three packets: every unit but the first, once, when the loss ends
/// right before it: nothing says whether it had an earlier packet.
const UNPROVEN: [(&str, [usize; 3]); 7] = [
    ("hevc/ffmpeg-hevc-bframes", [2, 74, 74]),
    ("hevc/gpac-hevc-bframes", [1, 74, 74]),
    ("ippp", [159, 179, 179]),
    ("ibbbp-pyramid", [135, 179, 179]),
    ("ibbbp-nopyramid", [135, 179, 179]),
    ("sliced", [1, 11, 11]),
    ("sliced-delimited", [0, 0, 0]),
];

/// Units that lost their parameter sets and nothing else: each IDR or IRAP
/// picture but the first that has them in a packet of their own, once per run
/// length (the loss ends with that packet). GPAC sends them in the SDP only. In
/// the sliced stream each set is a packet, and so is each delimiter.
const WITHOUT_PREFIX: [(&str, [usize; 3]); 7] = [
    ("hevc/ffmpeg-hevc-bframes", [2, 2, 2]),
    ("hevc/gpac-hevc-bframes", [0, 0, 0]),
    ("ippp", [3, 3, 3]),
    ("ibbbp-pyramid", [3, 3, 3]),
    ("ibbbp-nopyramid", [3, 3, 3]),
    ("sliced", [1, 2, 2]),
    ("sliced-delimited", [11, 12, 13]),
];

/// The one loss nothing on the wire shows: the first packet of the capture,
/// parameter sets in an aggregation packet of their own (in the sliced stream
/// its first ones).
const UNSEEN: [(&str, [usize; 3]); 7] = [
    ("hevc/ffmpeg-hevc-bframes", [1, 0, 0]),
    ("hevc/gpac-hevc-bframes", [0, 0, 0]),
    ("ippp", [1, 0, 0]),
    ("ibbbp-pyramid", [1, 0, 0]),
    ("ibbbp-nopyramid", [1, 0, 0]),
    ("sliced", [1, 1, 1]),
    ("sliced-delimited", [1, 1, 1]),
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
    for capture in sources() {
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
                unproven: pinned(&UNPROVEN, &capture, lost),
                without_prefix: pinned(&WITHOUT_PREFIX, &capture, lost),
                unseen: pinned(&UNSEEN, &capture, lost),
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
    let captures = sources();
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
            let before = total;
            let outcome = stream(capture, &order, &mut total);
            total.add(capture, &arrived, &outcome);
            let good = Tally {
                runs: total.runs,
                without_prefix: total.without_prefix,
                unproven: total.unproven,
                unseen: total.unseen,
                ..before
            };
            if total != good {
                println!("{} seed {seed}: {before:?} -> {total:?}", capture.name);
            }
        }
    }
    println!("random: {total:?}, {late_starts} late starts");
    assert!(late_starts > 0 && total.unproven > 0 && total.without_prefix > 0);
    let want = Tally {
        runs: captures.len() * usize::try_from(SEEDS).expect("small"),
        without_prefix: total.without_prefix,
        unproven: total.unproven,
        unseen: total.unseen,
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

/// The timestamps emitted, dropped, and emitted with an unproven start.
type Timestamps = (Vec<i64>, Vec<i64>, Vec<i64>);

/// Run `packets`. One the depacketiser refuses is an error the caller continues
/// past.
fn timestamps(mut depack: RtpStreamDepacketiser, packets: &[Vec<u8>]) -> Timestamps {
    let mut samples = Vec::new();
    for packet in packets {
        samples.extend(depack.push(TRACK, packet).unwrap_or_default());
    }
    samples.extend(depack.flush(TRACK).expect("flush"));
    let (mut dropped, mut unproven) = (Vec::new(), Vec::new());
    while let Some(event) = depack.poll_loss_event() {
        match event {
            RtpLossEvent::DroppedAccessUnit { pts, .. } => dropped.push(pts),
            RtpLossEvent::UnprovenAccessUnitStart { pts, .. } => unproven.push(pts),
            _ => {}
        }
    }
    let emitted = samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.pts()).expect("pts"))
        .collect();
    (emitted, dropped, unproven)
}

const ROOMY: usize = 1 << 20;

/// The timestamp of a dropped unit still gives the only whole one its duration.
#[test]
fn the_only_whole_unit_before_a_cut_one_is_emitted() {
    let packets = [slice(0, 0, true, true), slice(1, 3000, false, true)];
    assert_eq!(
        timestamps(synthetic(4, ROOMY), &packets),
        (vec![0], vec![3000], vec![])
    );
}

/// A packet cut short in transit still shows its marker, and past four octets
/// its sequence number: set, it ended its unit and the next one is whole.
#[test]
fn a_packet_that_arrives_cut_short_still_says_whether_it_ended_its_unit() {
    let run = |cut: &[u8], next_is_first: bool, also_lost: Option<usize>| {
        let mut packets = vec![
            slice(0, 0, true, true),
            slice(1, 3000, false, true),
            slice(2, 3000, false, false),
            cut.to_vec(),
            slice(4, 6000, true, next_is_first),
            slice(5, 9000, true, true),
        ];
        if let Some(at) = also_lost {
            packets.remove(at);
        }
        timestamps(synthetic(4, ROOMY), &packets)
    };
    let ended = slice(3, 3000, true, false);
    let began = slice(3, 6000, false, true);
    for len in [2, 4, 11] {
        assert_eq!(
            run(&ended[..len], true, None),
            (vec![0, 6000, 9000], vec![3000], vec![])
        );
        assert_eq!(
            run(&began[..len], false, None),
            (vec![0, 9000], vec![3000, 6000], vec![]),
            "the lost packet held the first slice, {len} octets"
        );
        assert_eq!(
            run(&began[..len], true, None),
            (vec![0, 6000, 9000], vec![3000], vec![6000]),
            "it held something else of that unit, {len} octets"
        );
    }
    // Two packets missing, the last of them cut short: only its own number shows
    // that it is the one before the next unit.
    let whole = (vec![0, 6000, 9000], vec![3000], vec![]);
    assert_eq!(run(&ended[..4], true, Some(2)), whole);
    let unproven = (vec![0, 6000, 9000], vec![3000], vec![6000]);
    assert_eq!(run(&ended[..2], true, Some(2)), unproven);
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
        (vec![0, 6000, 12_000], vec![3000, 9000], vec![]),
        "3000 lost its end with its source, 9000 was joined inside"
    );
}

/// RFC 3550 §A.1 discards the packet that announces a renumbering. The unit it
/// began is delivered only if its first slice was not in it; one it ended, or a
/// unit of its own, costs the next one nothing.
#[test]
fn a_renumbered_source_does_not_begin_with_a_beheaded_unit() {
    let before = [0u16, 1, 2, 3].map(|n| slice(5000 + n, u32::from(n) * 3000, true, true));
    let after = |first_ts: u32, first_marker: bool, next_is_first: bool| {
        let mut packets = before.to_vec();
        packets.extend([
            slice(9, first_ts, first_marker, true),
            slice(10, 90_000, true, next_is_first),
            slice(11, 93_000, true, true),
        ]);
        timestamps(synthetic(4, ROOMY), &packets)
    };
    let whole = vec![0, 3000, 6000, 9000, 90_000, 93_000];
    assert_eq!(
        after(90_000, false, false),
        (vec![0, 3000, 6000, 9000, 93_000], vec![90_000], vec![])
    );
    assert_eq!(
        after(90_000, false, true),
        (whole.clone(), vec![], vec![90_000])
    );
    assert_eq!(after(87_000, true, true), (whole.clone(), vec![], vec![]));
    assert_eq!(after(87_000, false, true), (whole, vec![], vec![]));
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
    let want = (vec![0, 6000, 9000], vec![], vec![]);
    assert_eq!(timestamps(synthetic(8, bound), &in_order), want);
    // Packet 1 last: it releases the other five at once.
    let mut late = in_order.to_vec();
    let first = late.remove(1);
    late.push(first);
    assert_eq!(timestamps(synthetic(8, bound), &late), want);
}

/// A packet from before the first one received shows that the first unit lacks
/// something, if it is of that unit. Without its first slice the unit goes.
#[test]
fn a_late_packet_from_before_the_first_shows_the_first_unit_is_incomplete() {
    let run = |first_is_first: bool, late: Vec<u8>| {
        let packets = [
            slice(10, 3000, false, first_is_first),
            late,
            slice(11, 3000, true, false),
            slice(12, 6000, true, true),
            slice(13, 9000, true, true),
        ];
        timestamps(synthetic(4, ROOMY), &packets)
    };
    let whole = vec![3000, 6000, 9000];
    assert_eq!(
        run(false, slice(9, 3000, false, true)),
        (vec![6000, 9000], vec![3000], vec![])
    );
    assert_eq!(
        run(true, slice(9, 3000, false, true)),
        (whole.clone(), vec![], vec![3000])
    );
    assert_eq!(
        run(true, slice(9, 0, true, true)),
        (whole.clone(), vec![], vec![])
    );
    let duplicate = slice(10, 3000, false, true);
    assert_eq!(run(true, duplicate), (whole, vec![], vec![]));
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
    assert_eq!(
        timestamps(aac_depacketiser(), &packets),
        (vec![0, 1024, 3072, 4096, 5120], vec![], vec![])
    );
}

/// Whether each random-access picture the capture has comes back as a sync
/// sample when the packets of `lost` are missing. `None` for one that does not.
fn sync_flags(
    capture: &Capture,
    depack: &mut RtpStreamDepacketiser,
    packets: &[Vec<u8>],
    lost: &[usize],
) -> Vec<Option<bool>> {
    let mut samples = Vec::new();
    for (n, packet) in packets.iter().enumerate() {
        if !lost.contains(&n) {
            samples.extend(depack.push(TRACK, packet).expect("push"));
        }
    }
    samples.extend(depack.flush(TRACK).expect("flush"));
    let random_access = capture.units.iter().filter(|unit| unit.is_sync);
    random_access
        .map(|unit| {
            samples
                .iter()
                .find(|s| s.timing.and_then(|t| t.pts()) == Some(i64::from(unit.timestamp)))
                .map(|s| s.flags.is_sync)
        })
        .collect()
}

/// A picture that lost its parameter sets is a sync sample only while the sets a
/// consumer holds are the ones it needs.
#[test]
fn a_picture_without_its_parameter_sets_is_a_sync_sample_only_if_the_track_has_them() {
    for capture in captures() {
        let sets: Vec<usize> = capture
            .units
            .iter()
            .filter(|unit| unit.is_sync)
            .map(|unit| unit.packets.start)
            .collect();
        if capture.name.contains("gpac") {
            continue; // Its parameter sets are in the SDP only.
        }
        let encoding = match capture.kind {
            RtpMediaKind::H265 => "H265",
            _ => "H264",
        };
        let depacketiser = |config: CodecConfig| {
            RtpStreamDepacketiser::new(
                vec![RtpStreamTrack::new(
                    TRACK,
                    capture.kind,
                    config,
                    transmux::VIDEO_CLOCK_TIMESCALE,
                )],
                test_harness::collect::rtp_limits(),
            )
        };
        let pending = || config_without_parameter_sets(encoding);
        let count = sets.len();
        assert!(count >= 3, "{}", capture.name);
        let all_but = |n: usize, flag: Option<bool>| {
            let mut flags = vec![Some(true); count];
            flags[n] = flag;
            flags
        };
        let whole = vec![Some(true); count];
        let packets = &capture.packets;
        let run = |config, packets: &[Vec<u8>], lost: &[usize]| {
            sync_flags(&capture, &mut depacketiser(config), packets, lost)
        };

        // From the SDP, or from an earlier picture.
        assert_eq!(run(capture.config.clone(), packets, &sets[1..2]), whole);
        assert_eq!(run(pending(), packets, &sets[1..2]), whole);

        // Joined inside the first picture: no set has arrived when the second
        // one comes without its own.
        let mut lost: Vec<usize> = (0..=sets[0] + 1).collect();
        lost.push(sets[1]);
        let mut want = all_but(1, Some(false));
        want[0] = None;
        assert_eq!(run(pending(), packets, &lost), want, "{}", capture.name);

        // The second picture brings another picture parameter set of the same id;
        // the third loses its own. A decoder that starts there would use the
        // configuration's.
        let mut changed = packets.clone();
        let last_set = changed[sets[1]].len() - 2;
        changed[sets[1]][last_set] ^= 0x10;
        let flags = run(capture.config.clone(), &changed, &sets[2..3]);
        assert_eq!(flags, all_but(2, Some(false)), "{}", capture.name);
    }
}

/// What a muxer makes of a sync sample that brings no parameter sets: MPEG-TS
/// puts the configuration's in front of it, so a receiver can start there.
#[test]
fn a_sync_sample_without_its_sets_is_a_ts_random_access_point() {
    for capture in captures() {
        let sets: Vec<usize> = capture
            .units
            .iter()
            .filter(|unit| unit.is_sync)
            .map(|unit| unit.packets.start)
            .collect();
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
        for (n, packet) in capture.packets.iter().enumerate() {
            if n != sets[1] {
                samples.extend(depack.push(TRACK, packet).expect("push"));
            }
        }
        samples.extend(depack.flush(TRACK).expect("flush"));
        let track = transmux::TrackSpec::new(
            TRACK,
            transmux::VIDEO_CLOCK_TIMESCALE,
            capture.config.clone(),
        );
        let ts = ts_of(track, samples);
        let back = test_harness::collect::media_from_ts(&ts).expect("demux");
        let kinds: &[u8] = match capture.kind {
            RtpMediaKind::H265 => &[0x40, 0x42, 0x44],
            _ => &[0x67, 0x68],
        };
        let mut points = 0;
        for sample in back.tracks[0].samples.iter().filter(|s| s.flags.is_sync) {
            let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("NAL units");
            for kind in kinds {
                assert!(nals.iter().any(|nal| nal[0] == *kind), "{}", capture.name);
            }
            points += 1;
        }
        let lost_a_slice = usize::from(capture.name.contains("gpac"));
        assert_eq!(points, sets.len() - lost_a_slice, "{}", capture.name);
    }
}

fn ts_of(track: transmux::TrackSpec, samples: Vec<transmux::Sample>) -> Vec<u8> {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::mux_stage::{MuxInput, MuxOutput};
    let mut stage =
        transmux::TsMuxStage::new(None, u64::MAX, test_harness::limits::ts_max_pcr_fill());
    let id = track.track_id;
    let mut out = Vec::new();
    let mut inputs = vec![MuxInput::Track(Box::new(track))];
    inputs.extend(
        samples
            .into_iter()
            .map(|sample| MuxInput::Sample { track: id, sample }),
    );
    for input in inputs {
        stage.feed(input, Instant::ZERO).expect("feed");
        while let Some(MuxOutput::Bytes(bytes)) = stage.poll() {
            out.extend_from_slice(&bytes);
        }
    }
    stage.finish().expect("finish");
    while let Some(MuxOutput::Bytes(bytes)) = stage.poll() {
        out.extend_from_slice(&bytes);
    }
    out
}

/// After a gap nothing says which fragment of an AAC access unit a packet holds,
/// so the unit goes and is named, whether or not the first one came.
#[test]
fn a_fragmented_aac_unit_after_a_gap_is_dropped_and_named() {
    let packet = |seq: u8, frame: u8, marker: bool, size: u8, data: &[u8]| {
        let mut packet = vec![0x80, if marker { 0xE1 } else { 0x61 }, 0, seq];
        packet.extend_from_slice(&(u32::from(frame) * 1024).to_be_bytes());
        packet.extend_from_slice(&[0, 0, 0, 1, 0, 16, 0, size << 3]);
        packet.extend_from_slice(data);
        packet
    };
    let packets = [
        packet(0, 0, true, 2, &[1, 2]),
        packet(1, 1, true, 2, &[1, 2]),
        packet(3, 3, false, 4, &[1, 2]),
        packet(4, 3, true, 4, &[3, 4]),
        packet(5, 4, true, 2, &[1, 2]),
    ];
    assert_eq!(
        timestamps(aac_depacketiser(), &packets),
        (vec![0, 1024, 4096], vec![3072], vec![])
    );
}

fn aac_depacketiser() -> RtpStreamDepacketiser {
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\na=fmtp:97 streamtype=5; mode=AAC-hbr; config=1190; sizeLength=13; indexLength=3; indexDeltaLength=3\r\n";
    let media = rtsp_runtime::sdp::SdpDescription::parse(sdp)
        .expect("parse sdp")
        .medias
        .remove(0);
    let track = sdp_track(&media).expect("a playable track");
    RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            RtpMediaKind::Aac,
            track.config,
            track.clock_rate,
        )],
        test_harness::collect::rtp_limits(),
    )
}
