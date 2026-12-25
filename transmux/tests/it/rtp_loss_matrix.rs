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
    /// Units that are one field of a frame.
    lone_fields: BTreeSet<usize>,
    /// Packets without a payload sent between the capture's own: the packet each
    /// one follows, in order. They take sequence numbers, so the capture's
    /// packets are renumbered.
    padding: Vec<usize>,
}

impl Capture {
    /// How many sequence numbers after the first an item was sent: a packet of
    /// the capture by its index, or a padding packet by its own after those.
    fn offset(&self, item: usize) -> usize {
        match item.checked_sub(self.packets.len()) {
            None => item + self.padding.iter().filter(|&&after| after < item).count(),
            Some(n) => self.padding[n] + 1 + n,
        }
    }

    /// The item as sent.
    fn wire(&self, item: usize) -> Vec<u8> {
        let after = item
            .checked_sub(self.packets.len())
            .map(|n| self.padding[n]);
        let mut packet = match after {
            None => self.packets[item].clone(),
            Some(after) => {
                // RFC 3550 §5.1: the padding bit, and a last octet that counts.
                let mut packet = self.packets[after][..RTP_HEADER].to_vec();
                packet[0] |= 0x20;
                packet[1] &= 0x7F;
                packet.extend_from_slice(&[0, 0, 0, 4]);
                packet
            }
        };
        let base = sequence(&self.packets[0]);
        let number = base.wrapping_add(u16::try_from(self.offset(item)).expect("short"));
        packet[2..4].copy_from_slice(&number.to_be_bytes());
        packet
    }

    /// The capture's packets sent between two sequence offsets, both excluded.
    fn between(&self, from: usize, to: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.packets.len()).filter(move |&n| (from + 1..to).contains(&self.offset(n)))
    }

    /// The same capture with a padding packet after about half of its packets.
    fn padded(mut self, seed: u64) -> Self {
        let mut random = Random(seed);
        self.padding = (0..self.packets.len())
            .filter(|_| random.below(2) == 0)
            .collect();
        self
    }

    /// How many pictures begin in packet `n`.
    fn pictures_begun_in(&self, n: usize) -> usize {
        let packet = &self.packets[n..=n];
        if self.kind != RtpMediaKind::H264 || !starts_a_nal(self.kind, &packet[0]) {
            return 0;
        }
        nals_on_the_wire(self.kind, packet)
            .iter()
            .filter(|nal| is_slice(self.kind, nal) && nal[1] & 0x80 != 0)
            .count()
    }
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
        lone_fields: BTreeSet::new(),
        padding: Vec::new(),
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
    for (name, together, delimited) in [
        ("fields-together", true, false),
        ("fields-together-delimited", true, true),
        ("fields-apart", false, false),
        ("fields-apart-delimited", false, true),
    ] {
        sources.push(interlaced(name, together, delimited));
    }
    sources
}

/// A stream of field pairs with a frame now and then (PAFF), two slices a
/// picture, one NAL unit to a packet: no capture here is field coded. Both fields
/// of a pair in one unit, or each in its own with its own timestamp; with an
/// access unit delimiter in front of each picture or without.
fn interlaced(name: &'static str, together: bool, delimited: bool) -> Capture {
    use crate::rtp_stream_paff::{config, pps, sps};
    const FRAMES: u32 = 16;
    const GOP: u32 = 8;
    const FRAME_TICKS: u32 = 3600;
    let slice = |frame: u32, field: Option<bool>, first_mb: u64| {
        let idr = frame.is_multiple_of(GOP) && field != Some(true);
        let mut w = crate::bit_writer::BitWriter::new();
        w.ue(first_mb);
        w.ue(7);
        w.ue(0);
        w.u(4, u64::from(frame % GOP));
        w.u(1, u64::from(field.is_some()));
        if let Some(bottom) = field {
            w.u(1, u64::from(bottom));
        }
        if idr {
            w.ue(u64::from(frame / GOP));
        }
        w.u(
            6,
            u64::from(frame % GOP * 2 + u32::from(field == Some(true))),
        );
        w.ue(1);
        w.u(16, 0x8000 | u64::from(frame) << 4 | first_mb);
        crate::rtp_stream_paff::nal(if idr { 5 } else { 1 }, w.trailing())
    };
    let mut units: Vec<(u32, Vec<Vec<u8>>)> = Vec::new();
    let mut lone_fields = BTreeSet::new();
    for frame in 0..FRAMES {
        let fields: &[Option<bool>] = match frame % 5 {
            3 => &[None],
            _ => &[Some(false), Some(true)],
        };
        for (n, &field) in fields.iter().enumerate() {
            let mut nals = Vec::new();
            if delimited {
                nals.push(vec![0x09, 0xF0]);
            }
            if frame.is_multiple_of(GOP) && n == 0 {
                nals.extend([sps(), pps()]);
            }
            nals.extend([slice(frame, field, 0), slice(frame, field, 8)]);
            let time = (frame + 1) * FRAME_TICKS;
            match units.last_mut() {
                Some((_, unit)) if together && n > 0 => unit.extend(nals),
                _ => {
                    if field.is_some() && !together {
                        lone_fields.insert(units.len());
                    }
                    let offset = FRAME_TICKS / 2 * u32::try_from(n).expect("0 or 1");
                    units.push((time + offset, nals));
                }
            }
        }
    }
    let mut packets: Vec<Vec<u8>> = Vec::new();
    for (time, nals) in &units {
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
    let mut capture = capture_of(name, RtpMediaKind::H264, config(), packets);
    capture.lone_fields = lone_fields;
    capture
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
    /// Not at all, and named, although its slices arrived: the one picture it
    /// holds may be the second of two, and nothing received tells.
    Unclear,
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
/// count as lost. `reads_sets`: whether the reader knows the parameter sets, and
/// so a field from a frame.
fn truth(
    capture: &Capture,
    arrived: &[bool],
    reads_sets: bool,
) -> (BTreeMap<usize, Want>, Vec<usize>) {
    let mut wants = BTreeMap::new();
    let first = arrived.iter().position(|a| *a);
    let last = arrived.iter().rposition(|a| *a);
    let (Some(first), Some(last)) = (first, last) else {
        return (wants, Vec::new());
    };
    // Whether the packets lost before `start` are known to be of an earlier unit.
    let is_known_to_follow = |start: usize| {
        let lost = (0..start).rev().take_while(|&p| !arrived[p]).count();
        let before = start - lost;
        let cut_unit_was_open =
            before > first && capture.unit_of[before - 1] == capture.unit_of[start - 1];
        let marker_seen = (first..before).any(|p| arrived[p] && is_marked(&capture.packets[p]));
        lost == 1 && cut_unit_was_open && marker_seen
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
            || is_known_to_follow(start)
        {
            Want::Whole
        } else {
            Want::Unproven
        };
        wants.insert(n, want);
    }
    let pictures = |n: usize| -> usize {
        let packets = capture.units[n].packets.clone();
        packets
            .filter(|&p| arrived[p])
            .map(|p| capture.pictures_begun_in(p))
            .sum()
    };
    let is_proven = |n: usize| {
        let start = capture.units[n].packets.start;
        start == first || arrived[start - 1] || is_known_to_follow(start)
    };
    // What a stream reader has to have seen of lone fields: one known whole, that
    // is not the first unit, before it gives up waiting.
    let shows_lone_fields = |m: usize| {
        capture.lone_fields.contains(&m)
            && capture.units[m].packets.start > first
            && wants.get(&m) == Some(&Want::Whole)
            && is_proven(m)
    };
    let units_hold_two = (0..capture.units.len()).any(|n| pictures(n) > 1);
    let unclear: Vec<usize> = wants
        .iter()
        .filter(|&(&n, want)| {
            let is_judged = match want {
                Want::Whole => !is_proven(n),
                Want::Unproven | Want::From(_) => true,
                _ => false,
            };
            let tells = if reads_sets {
                !capture.lone_fields.contains(&n) || (0..=n + 16).any(shows_lone_fields)
            } else {
                !units_hold_two
            };
            is_judged && pictures(n) == 1 && !tells
        })
        .map(|(&n, _)| n)
        .collect();
    for n in unclear {
        wants.insert(n, Want::Unclear);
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
    /// Units dropped with all their slices, because the picture they hold may be
    /// the second of two.
    unclear: usize,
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
        let (wants, inner_losses) = truth(capture, arrived, !outcome.own_sets_only);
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
                    Want::Unclear => self.unclear += 1,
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
            if matches!(want, Want::Dropped | Want::Unclear) || data != length_prefixed(&nals) {
                self.corrupt += 1;
                continue;
            }
            match want {
                Want::From(_) => self.without_prefix += 1,
                Want::Unseen(_) => self.unseen += 1,
                Want::Unproven => self.unproven += 1,
                Want::Whole | Want::Dropped | Want::Unclear => {}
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
    for &item in order {
        samples.extend(depack.push(TRACK, &capture.wire(item)).expect("push"));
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
                let lost =
                    (0..capture.packets.len()).filter(|&n| (from..to).contains(&capture.offset(n)));
                outcome.in_gaps.extend(lost);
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
    let packets: Vec<Vec<u8>> = order.iter().map(|&item| capture.wire(item)).collect();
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
            let (from, to) = (capture.offset(order[at - 1]), capture.offset(order[at]));
            outcome.in_gaps.extend(capture.between(from, to));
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
    let mut order: Vec<usize> = (0..arrived.len())
        .filter(|&n| arrived[n])
        .chain(arrived.len()..arrived.len() + capture.padding.len())
        .collect();
    order.sort_by_key(|&item| capture.offset(item));
    (order, arrived)
}

/// What must come of the units next to a loss when 1, 2 or 3 packets are lost
/// together, summed over every position. The rest of a [`Tally`] must be 0.
struct Pinned {
    source: &'static str,
    /// Whole units reported as unproven. One packet: each single-packet unit
    /// followed by another (the lost packet could as well be the start of the
    /// next), plus the last packet of the first unit, lost before any marker has
    /// shown that this stream marks its unit ends. Two or three: every unit but
    /// the first, once, when the loss ends right before it.
    unproven: [usize; 3],
    /// Units that lost only what precedes their slices: each random-access
    /// picture but the first that has its parameter sets in packets of their own,
    /// and each picture with a delimiter in one.
    without_prefix: [usize; 3],
    /// The same for the first unit, whose loss nothing on the wire shows.
    unseen: [usize; 3],
    /// Units dropped with all their slices, because they hold one picture that
    /// may be the second of two.
    unclear: [usize; 3],
}

const fn pinned(
    source: &'static str,
    unproven: [usize; 3],
    without_prefix: [usize; 3],
    unseen: [usize; 3],
    unclear: [usize; 3],
) -> Pinned {
    Pinned {
        source,
        unproven,
        without_prefix,
        unseen,
        unclear,
    }
}

const NONE: [usize; 3] = [0; 3];

/// Sources whose units hold one picture: both readers.
const ONE_PICTURE: [Pinned; 7] = [
    pinned(
        "hevc/ffmpeg-hevc-bframes",
        [2, 74, 74],
        [2; 3],
        [1, 0, 0],
        NONE,
    ),
    pinned("hevc/gpac-hevc-bframes", [1, 74, 74], NONE, NONE, NONE),
    pinned("ippp", [159, 179, 179], [3; 3], [1, 0, 0], NONE),
    pinned("ibbbp-pyramid", [135, 179, 179], [3; 3], [1, 0, 0], NONE),
    pinned("ibbbp-nopyramid", [135, 179, 179], [3; 3], [1, 0, 0], NONE),
    pinned("sliced", [1, 11, 11], [1, 2, 2], [1; 3], NONE),
    pinned("sliced-delimited", NONE, [11, 12, 13], [1; 3], NONE),
];

/// Field-coded sources. The streaming reader knows the parameter sets, so what
/// it gives up is a lone field before the stream has shown how it sends them.
const FIELDS_STREAMED: [Pinned; 4] = [
    pinned("fields-together", [1, 15, 15], [1, 2, 2], [1, 1, 0], NONE),
    pinned(
        "fields-together-delimited",
        NONE,
        [15, 16, 17],
        [1, 1, 1],
        NONE,
    ),
    pinned("fields-apart", [1, 28, 28], [1, 2, 2], [1, 1, 0], NONE),
    pinned(
        "fields-apart-delimited",
        NONE,
        [28, 29, 30],
        [1, 1, 1],
        NONE,
    ),
];

/// The whole-buffer reader does not, so with fields together it gives up every
/// frame behind an unproven start; with fields apart it has no doubt.
const FIELDS_BUFFERED: [Pinned; 4] = [
    pinned("fields-together", [1, 12, 12], NONE, [1, 1, 0], [1, 5, 5]),
    pinned(
        "fields-together-delimited",
        NONE,
        [12, 12, 12],
        [1, 1, 1],
        [3, 7, 8],
    ),
    pinned("fields-apart", [1, 28, 28], [1, 2, 2], [1, 1, 0], NONE),
    pinned(
        "fields-apart-delimited",
        NONE,
        [28, 29, 30],
        [1, 1, 1],
        NONE,
    ),
];

/// Lose every packet, adjacent pair and adjacent triple of `sources` in turn.
fn every_adjacent_loss(
    sources: Vec<Capture>,
    lengths: std::ops::RangeInclusive<usize>,
    fields: &[Pinned],
    what: &str,
    run: impl Fn(&Capture, &[usize], &mut Tally) -> Outcome,
) {
    let mut failures = Vec::new();
    for capture in sources {
        let pinned = ONE_PICTURE
            .iter()
            .chain(fields)
            .find(|pinned| pinned.source == capture.name)
            .expect("every source is pinned");
        for lost in lengths.clone() {
            let mut tally = Tally::default();
            for at in 0..=capture.packets.len() - lost {
                let (order, arrived) = without(&capture, at..at + lost);
                let outcome = run(&capture, &order, &mut tally);
                tally.add(&capture, &arrived, &outcome);
            }
            println!("{what} {} x{lost}: {tally:?}", capture.name);
            let want = Tally {
                runs: capture.packets.len() + 1 - lost,
                unproven: pinned.unproven[lost - 1],
                without_prefix: pinned.without_prefix[lost - 1],
                unseen: pinned.unseen[lost - 1],
                unclear: pinned.unclear[lost - 1],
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
    every_adjacent_loss(sources(), 1..=3, &FIELDS_STREAMED, "stream", stream);
}

#[test]
fn every_adjacent_loss_costs_the_whole_buffer_reader_the_same() {
    let run = |capture: &Capture, order: &[usize], _: &mut Tally| whole_buffer(capture, order);
    every_adjacent_loss(sources(), 1..=3, &FIELDS_BUFFERED, "buffer", run);
}

fn padded_sources() -> Vec<Capture> {
    (0..)
        .zip(sources())
        .map(|(seed, source)| source.padded(seed))
        .collect()
}

/// Padding between the lost packets, or anywhere, changes nothing: the pairs
/// include every last packet of a unit lost with the first of the next, and a
/// padding packet received between them.
#[test]
fn padding_between_the_lost_packets_hides_none_from_the_stream() {
    let (sources, fields) = (padded_sources(), &FIELDS_STREAMED);
    every_adjacent_loss(sources, 1..=2, fields, "padded stream", stream);
}

#[test]
fn padding_between_the_lost_packets_hides_none_from_the_whole_buffer_reader() {
    let run = |capture: &Capture, order: &[usize], _: &mut Tally| whole_buffer(capture, order);
    let (sources, fields) = (padded_sources(), &FIELDS_BUFFERED);
    every_adjacent_loss(sources, 1..=2, fields, "padded buffer", run);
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
    const SEEDS: u64 = 60;
    const DELAY: usize = 8;
    let (mut total, mut late_starts) = (Tally::default(), 0);
    let mut captures = sources();
    captures.extend(padded_sources());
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
            for item in 0..capture.padding.len() {
                let item = count + item;
                arrivals.push((capture.offset(item) + random.below(DELAY), item));
            }
            for n in (0..count).filter(|&n| arrived[n]) {
                arrivals.push((capture.offset(n) + random.below(DELAY), n));
                if random.below(10) == 0 {
                    arrivals.push((capture.offset(n) + random.below(2 * DELAY), n));
                }
            }
            arrivals.sort_by_key(|&(when, _)| when);
            let mut order: Vec<usize> = arrivals.into_iter().map(|(_, n)| n).collect();
            let media = order.iter().position(|&item| item < count).expect("media");
            order[..=media].rotate_right(1);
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
                unclear: total.unclear,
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
        unclear: total.unclear,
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
    let bound = 2 * (slice(0, 0, false, true).len() + rtp_packet::payload::NAL_UNIT_OVERHEAD);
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
    assert_eq!(run(true, duplicate), (whole.clone(), vec![], vec![]));
    let mut padding = slice(9, 3000, false, true);
    padding.truncate(RTP_HEADER);
    assert_eq!(run(true, padding), (whole, vec![], vec![]));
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

/// Parameter sets in a packet and marker of their own come back behind a gap, so
/// the picture that follows them is a sync sample; if they are lost, it is one
/// only while the track has them.
#[test]
fn parameter_sets_of_their_own_come_back_and_decide_about_sync() {
    let pps = [0x68, 0xEE, 0x3C, 0x80];
    let CodecConfig::Avc { config: stated, .. } = crate::rtp_stream_paff::config() else {
        panic!("an AVC config");
    };
    let sps = stated.config.sps[0].get().to_vec();
    let idr = [0x65, 0x88, 0x84, 0x21];
    let packet = |seq: u16, ts: u32, marker: bool, nal: &[u8]| {
        let mut packet = slice(seq, ts, marker, true);
        packet.truncate(RTP_HEADER);
        packet.extend_from_slice(nal);
        packet
    };
    let run = |received: &[u16]| {
        let sent = [
            packet(0, 0, true, &[0x61, 0x9A, 0x01]),
            packet(1, 3000, true, &[0x61, 0x9A, 0x02]),
            packet(2, 6000, false, &sps),
            packet(3, 6000, true, &pps),
            packet(4, 9000, true, &idr),
            packet(5, 12_000, true, &[0x61, 0x9A, 0x03]),
        ];
        let mut depack = synthetic(4, ROOMY);
        let mut samples = Vec::new();
        for &n in received {
            samples.extend(depack.push(TRACK, &sent[usize::from(n)]).expect("push"));
        }
        samples.extend(depack.flush(TRACK).expect("flush"));
        samples
            .iter()
            .map(|s| {
                (
                    s.timing.and_then(|t| t.pts()).expect("pts"),
                    s.flags.is_sync,
                )
            })
            .collect::<Vec<_>>()
    };
    let sets_and_idr = [(6000, false), (9000, true), (12_000, false)];
    assert_eq!(run(&[0, 1, 2, 3, 4, 5])[2..], sets_and_idr);
    assert_eq!(run(&[0, 2, 3, 4, 5])[1..], sets_and_idr);
    // The sets are cut: the picture is whole and nothing explains it.
    assert_eq!(run(&[0, 1, 2, 4, 5])[2..], [(9000, false), (12_000, false)]);
    // They are gone without a trace of their own.
    assert_eq!(run(&[0, 1, 4, 5])[2..], [(9000, false), (12_000, false)]);
}

/// A copy of a parameter set with zero bytes behind it, as some session
/// descriptions carry, is the same set.
#[test]
fn trailing_zero_bytes_do_not_make_another_parameter_set() {
    let captures = captures();
    let Some(capture) = captures.iter().find(|c| c.name == "ippp") else {
        return;
    };
    let mut config = capture.config.clone();
    let CodecConfig::Avc { config: avc, .. } = &mut config else {
        panic!("an AVC config");
    };
    let mut pps = avc.config.pps[0].get().to_vec();
    pps.push(0);
    avc.config.pps[0] = isobmff::AvcPps::new(pps);
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            capture.kind,
            config,
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        test_harness::collect::rtp_limits(),
    );
    let sets: Vec<usize> = capture
        .units
        .iter()
        .filter(|unit| unit.is_sync)
        .map(|unit| unit.packets.start)
        .collect();
    let flags = sync_flags(capture, &mut depack, &capture.packets, &sets[1..2]);
    assert_eq!(flags, vec![Some(true); sets.len()]);
}

/// `units` of `capture` sent one after the other, 3600 ticks apart, less the
/// packets whose place in that sequence is in `lost`: the timestamps emitted
/// before the end of the stream and those after, and the ones dropped.
fn replay(
    capture: &Capture,
    units: &[usize],
    lost: std::ops::Range<usize>,
) -> (Vec<i64>, Vec<i64>, Vec<i64>) {
    let roomy = test_harness::collect::rtp_limits().max_au_bytes;
    replay_bounded(capture, units, lost, roomy)
}

fn replay_bounded(
    capture: &Capture,
    units: &[usize],
    lost: std::ops::Range<usize>,
    max_au_bytes: usize,
) -> (Vec<i64>, Vec<i64>, Vec<i64>) {
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            capture.kind,
            capture.config.clone(),
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        test_harness::collect::rtp_limits()
            .with_reorder_depth(0)
            .with_max_au_bytes(max_au_bytes),
    );
    let times = |samples: Vec<transmux::Sample>| -> Vec<i64> {
        let pts = samples.iter().map(|s| s.timing.and_then(|t| t.pts()));
        pts.map(|pts| pts.expect("pts") / 3600).collect()
    };
    let mut before = Vec::new();
    let mut number = 0;
    for (n, &unit) in units.iter().enumerate() {
        for packet in &capture.packets[capture.units[unit].packets.clone()] {
            let mut packet = packet.clone();
            packet[2..4].copy_from_slice(&u16::try_from(number).expect("short").to_be_bytes());
            let time = u32::try_from(n * 3600).expect("short");
            packet[4..8].copy_from_slice(&time.to_be_bytes());
            if !lost.contains(&number) {
                before.extend(depack.push(TRACK, &packet).expect("push"));
            }
            number += 1;
        }
    }
    let after = depack.flush(TRACK).expect("flush");
    let mut dropped = Vec::new();
    while let Some(event) = depack.poll_loss_event() {
        if let RtpLossEvent::DroppedAccessUnit { pts, .. } = event {
            dropped.push(pts / 3600);
        }
    }
    (times(before), times(after), dropped)
}

/// A field alone in its unit behind a loss, in a stream that has not shown yet
/// how it sends fields, waits with what follows it for a unit that does.
#[test]
fn a_lone_field_waits_for_the_stream_to_show_how_it_sends_fields() {
    const HELD: usize = 16;
    let together = interlaced("fields-together", true, false);
    let frames: Vec<usize> = (0..together.units.len())
        .filter(|&n| together.units[n].nals.len() == 2)
        .collect();
    assert_eq!(frames, [3, 13]);
    let (frame, pair) = (frames[0], 4);
    // Packets 2 and 3 are the first field of the pair.
    let replay_together = |units: &[usize]| {
        let (mut all, after, dropped) = replay(&together, units, 2..4);
        let emitted_before_the_end = all.len();
        all.extend(after);
        (all, dropped, emitted_before_the_end)
    };
    let (all, dropped, _) = replay_together(&[frame, pair, frame, pair, frame]);
    assert_eq!((all, dropped), (vec![0, 2, 3, 4], vec![1]), "a pair tells");
    let (all, dropped, _) = replay_together(&[frame, pair, frame, frame]);
    assert_eq!((all, dropped), (vec![0, 2, 3], vec![1]), "nothing told");

    // No more than sixteen units wait.
    let mut units = vec![frame, pair];
    units.extend([frame; HELD]);
    let (all, dropped, before) = replay_together(&units);
    assert_eq!((all.len(), dropped), (HELD + 1, vec![1]));
    assert!(before > HELD / 2, "{before} came before the end");
    units.pop();
    let (_, _, before) = replay_together(&units);
    assert!(before <= 1, "{before} while they all wait");

    let apart = interlaced("fields-apart", false, false);
    let field = *apart.lone_fields.iter().nth(4).expect("a field");
    let frame = (0..apart.units.len())
        .find(|n| !apart.lone_fields.contains(n))
        .expect("a frame");
    // Packet 3 ended a unit of its own, or began the field's.
    let units = [frame, frame, field, frame, field, frame];
    let (mut all, after, dropped) = replay(&apart, &units, 2..4);
    all.extend(after);
    assert_eq!((all, dropped), (vec![0, 2, 3, 4, 5], vec![]));
    let (mut all, after, dropped) = replay(&apart, &units[..4], 2..4);
    all.extend(after);
    assert_eq!((all, dropped), (vec![0, 3], vec![2]), "nothing told");
}

/// The units held while the stream has not shown how it sends fields count
/// against the caller's `max_au_bytes`: at the bound the oldest is dropped.
#[test]
fn units_held_for_the_field_question_stay_within_max_au_bytes() {
    let together = interlaced("fields-together", true, false);
    let frame = (0..together.units.len())
        .find(|&n| together.units[n].nals.len() == 2)
        .expect("a frame");
    let pair = 4;
    let bytes = |unit: usize| -> usize {
        together.units[unit]
            .nals
            .iter()
            .map(|nal| nal.len() + 4)
            .sum()
    };
    let charged = |unit: usize| -> usize {
        together.packets[together.units[unit].packets.clone()]
            .iter()
            .map(Vec::len)
            .sum::<usize>()
            + together.units[unit].nals.len() * rtp_packet::payload::NAL_UNIT_OVERHEAD
    };
    let bound = charged(frame).max(charged(pair)).max(3 * bytes(frame));
    let repeats = bound.div_ceil(bytes(frame)) + 2;
    const WAITING: usize = 10;
    let mut units = vec![frame, pair];
    units.extend(std::iter::repeat_n(frame, repeats));
    let roomy = test_harness::collect::rtp_limits().max_au_bytes;
    let (before, _, dropped) = replay_bounded(&together, &units[..WAITING], 2..4, roomy);
    assert!(before.len() <= 1, "{} while they all wait", before.len());
    assert_eq!(dropped, [1]);
    let (before, after, dropped) = replay_bounded(&together, &units, 2..4, bound);
    assert_eq!(dropped, [1], "the field is reported, once");
    assert!(before.len() >= 5, "{} came before the end", before.len());
    assert_eq!(
        before.len() + after.len(),
        units.len() - 1,
        "every frame is delivered"
    );
}

/// What a source showed of how it sends fields is not carried to the next one.
#[test]
fn another_source_does_not_inherit_how_the_last_sent_fields() {
    let together = interlaced("fields-together", true, false);
    let apart = interlaced("fields-apart", false, false);
    let pair = 4;
    let field = *apart.lone_fields.iter().nth(4).expect("a field");
    let frame = (0..apart.units.len())
        .find(|n| !apart.lone_fields.contains(n))
        .expect("a frame");
    let mut depack = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TRACK,
            apart.kind,
            apart.config.clone(),
            transmux::VIDEO_CLOCK_TIMESCALE,
        )],
        test_harness::collect::rtp_limits().with_reorder_depth(0),
    );
    let number = std::cell::Cell::new(0u16);
    let time = std::cell::Cell::new(0u32);
    let mut send = |capture: &Capture, unit: usize, ssrc: u32, lost: bool| {
        let mut out = Vec::new();
        for packet in &capture.packets[capture.units[unit].packets.clone()] {
            let mut packet = packet.clone();
            packet[2..4].copy_from_slice(&number.get().to_be_bytes());
            packet[4..8].copy_from_slice(&time.get().to_be_bytes());
            packet[8..12].copy_from_slice(&ssrc.to_be_bytes());
            number.set(number.get().wrapping_add(1));
            if !lost {
                out.extend(depack.push(TRACK, &packet).expect("push"));
            }
        }
        time.set(time.get() + 3600);
        out.len()
    };
    send(&together, 3, 1, false);
    send(&together, pair, 1, false);
    send(&together, 3, 1, false);
    number.set(0);
    let mut delivered = send(&apart, frame, 2, false);
    delivered += send(&apart, field, 2, false);
    delivered += send(&apart, frame, 2, true);
    delivered += send(&apart, field, 2, false);
    delivered += send(&apart, frame, 2, false);
    delivered += depack.flush(TRACK).expect("flush").len();
    let mut dropped = Vec::new();
    while let Some(event) = depack.poll_loss_event() {
        if let RtpLossEvent::DroppedAccessUnit { pts, .. } = event {
            dropped.push(pts / 3600);
        }
    }
    assert_eq!(
        dropped,
        Vec::<i64>::new(),
        "the field after the loss is whole"
    );
    assert!(delivered >= 4, "{delivered} delivered");
}

/// Padding inside a unit is no hole in it, and takes part in no fragment.
#[test]
fn padding_inside_an_aac_unit_leaves_it_whole() {
    let packet = |seq: u8, marker: bool, frame: u8, payload: &[u8]| {
        let mut packet = vec![0x80, if marker { 0xE1 } else { 0x61 }, 0, seq];
        packet.extend_from_slice(&(u32::from(frame) * 1024).to_be_bytes());
        packet.extend_from_slice(&[0, 0, 0, 1]);
        packet.extend_from_slice(payload);
        packet
    };
    let packets = [
        packet(0, true, 0, &[0, 16, 0, 2 << 3, 1, 2]),
        packet(1, false, 1, &[0, 16, 0, 4 << 3, 1, 2]),
        packet(2, false, 1, &[]),
        packet(3, true, 1, &[0, 16, 0, 4 << 3, 3, 4]),
        packet(4, true, 2, &[0, 16, 0, 2 << 3, 1, 2]),
    ];
    assert_eq!(
        timestamps(aac_depacketiser(), &packets),
        (vec![0, 1024, 2048], vec![], vec![])
    );
}

/// A stray packet of another source between two losses: the unit that follows is
/// not the first of a new source but one behind a gap of unknown size.
#[test]
fn a_stray_source_between_two_losses_does_not_hide_them() {
    let run = |next_is_first: bool| {
        let packets = [
            slice(0, 0, true, true),
            slice(1, 3000, false, true),
            // 2: the end of that unit.
            from_source(9, 500, 77_000, true, true),
            // 3: the start of the next one.
            slice(4, 6000, true, next_is_first),
            slice(5, 9000, true, true),
        ];
        timestamps(synthetic(4, ROOMY), &packets)
    };
    let (emitted, dropped, unproven) = run(true);
    assert!(emitted.contains(&6000) && dropped.contains(&3000));
    assert_eq!(unproven, [6000]);
    let (emitted, dropped, _) = run(false);
    assert!(!emitted.contains(&6000) && dropped.contains(&6000));
}

fn four_slice_stream_with_strays(units: u32, every: usize, mid: bool) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut seq = 0u16;
    let mut stray_seq = 500u16;
    let mut n = 0usize;
    for unit in 0..units {
        for k in 0..4u32 {
            n += 1;
            if n.is_multiple_of(every) && (mid || k == 0) {
                packets.push(from_source(9, stray_seq, 77_000, true, true));
                stray_seq = stray_seq.wrapping_add(1);
            }
            packets.push(from_source(1, seq, unit * 3000, k == 3, k == 0));
            seq = seq.wrapping_add(1);
        }
    }
    packets
}

/// A stray packet of another source is on probation (RFC 3550 §8.2, §A.1): it
/// costs the unit it interrupts nothing, and none after it.
#[test]
fn strays_cost_no_unit() {
    const UNITS: u32 = 500;
    const EVERY: usize = 66;
    for mid in [false, true] {
        let packets = four_slice_stream_with_strays(UNITS, EVERY, mid);
        let (emitted, dropped, _) = timestamps(synthetic(4, ROOMY), &packets);
        assert!(dropped.is_empty(), "mid {mid}: {dropped:?}");
        assert_eq!(emitted.len(), usize::try_from(UNITS).unwrap(), "mid {mid}");
    }
}

/// Packets of another SSRC mixed into a four-slice H.264 stream, no loss (#5153).
/// Every unit of the main source must come out whole and nothing of a stray one.
mod strays {
    use super::*;

    const FRAME_TICKS: u32 = 3000;
    const SLICES: u32 = 4;
    const STRAY_NAL: u8 = 0x25;
    const MAIN_NAL: u8 = 0x65;
    const MAIN: u32 = 1;
    const STRAY_BASE: u32 = 100;

    #[derive(Clone, Copy)]
    pub(super) enum StraySequence {
        Random,
        Consecutive,
        SameAsMain,
    }

    #[derive(Clone, Copy)]
    pub(super) struct Plan {
        pub seed: u64,
        pub units: u32,
        pub per_thousand: usize,
        pub burst: usize,
        pub sources: u32,
        pub sequence: StraySequence,
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    pub(super) struct Outcome {
        pub strays: usize,
        pub emitted: usize,
        pub cut: usize,
        pub missing: usize,
        pub from_stray: usize,
        pub mixed: usize,
        pub dropped: usize,
    }

    impl Outcome {
        fn clean(units: u32, strays: usize) -> Self {
            Self {
                strays,
                emitted: usize::try_from(units).unwrap(),
                ..Self::default()
            }
        }
    }

    fn expected(unit: u32) -> Vec<u8> {
        let mut data = Vec::new();
        for k in 0..SLICES {
            let seq = unit * SLICES + k;
            data.extend_from_slice(&[0, 0, 0, 3, MAIN_NAL, if k == 0 { 0x88 } else { 0x08 }]);
            data.push(seq.to_be_bytes()[3]);
        }
        data
    }

    fn stray_packet(source: u32, seq: u16, random: &mut Random) -> Vec<u8> {
        let ts = u32::try_from(random.below(1 << 30)).unwrap();
        let (marker, first) = (random.below(2) == 0, random.below(2) == 0);
        let mut packet = from_source(STRAY_BASE + source, seq, ts, marker, first);
        packet[12] = STRAY_NAL;
        packet
    }

    pub(super) fn wire(plan: Plan) -> (Vec<Vec<u8>>, usize) {
        let mut random = Random(plan.seed);
        let mut packets = Vec::new();
        let mut strays = 0;
        let mut seq = 0u16;
        let mut bursting = 0usize;
        let mut source = 0u32;
        let mut next: Vec<u16> = (0..plan.sources)
            .map(|_| u16::try_from(random.below(1 << 16)).unwrap())
            .collect();
        for unit in 0..plan.units {
            for k in 0..SLICES {
                if bursting == 0 && random.below(1000) < plan.per_thousand {
                    bursting = plan.burst;
                    source = u32::try_from(random.below(plan.sources as usize)).unwrap();
                }
                if bursting > 0 {
                    bursting -= 1;
                    strays += 1;
                    let stray_seq = match plan.sequence {
                        StraySequence::Random => u16::try_from(random.below(1 << 16)).unwrap(),
                        StraySequence::SameAsMain => seq,
                        StraySequence::Consecutive => {
                            let n = &mut next[source as usize];
                            *n = n.wrapping_add(1);
                            *n
                        }
                    };
                    packets.push(stray_packet(source, stray_seq, &mut random));
                }
                packets.push(from_source(
                    MAIN,
                    seq,
                    unit * FRAME_TICKS,
                    k == SLICES - 1,
                    k == 0,
                ));
                seq = seq.wrapping_add(1);
            }
        }
        (packets, strays)
    }

    pub(super) fn judge(
        mut depack: RtpStreamDepacketiser,
        packets: &[Vec<u8>],
        units: u32,
        strays: usize,
    ) -> Outcome {
        let mut samples = Vec::new();
        for packet in packets {
            samples.extend(depack.push(TRACK, packet).unwrap_or_default());
        }
        samples.extend(depack.flush(TRACK).expect("flush"));
        let mut outcome = Outcome {
            strays,
            ..Outcome::default()
        };
        let mut seen = BTreeSet::new();
        for sample in &samples {
            let data = sample.data.to_vec();
            let heads: Vec<u8> = data.chunks(7).filter_map(|c| c.get(4).copied()).collect();
            let of_strays = heads.iter().filter(|&&h| h == STRAY_NAL).count();
            if of_strays == heads.len() {
                outcome.from_stray += 1;
                continue;
            }
            if of_strays > 0 {
                outcome.mixed += 1;
                continue;
            }
            let pts = sample.timing.and_then(|t| t.pts()).expect("pts");
            let unit = u32::try_from(pts / i64::from(FRAME_TICKS)).expect("unit");
            assert!(seen.insert(unit), "unit {unit} twice");
            outcome.emitted += 1;
            outcome.cut += usize::from(data != expected(unit));
        }
        outcome.missing = usize::try_from(units).unwrap() - seen.len();
        while let Some(event) = depack.poll_loss_event() {
            outcome.dropped += usize::from(matches!(event, RtpLossEvent::DroppedAccessUnit { .. }));
        }
        outcome
    }

    pub(super) fn run(plan: Plan) -> Outcome {
        let (packets, strays) = wire(plan);
        judge(synthetic(4, ROOMY), &packets, plan.units, strays)
    }

    fn plan(seed: u64, per_thousand: usize, burst: usize, sources: u32, s: StraySequence) -> Plan {
        Plan {
            seed,
            units: 2000,
            per_thousand,
            burst,
            sources,
            sequence: s,
        }
    }

    fn assert_clean(name: &str, plan: Plan) {
        let outcome = run(plan);
        assert!(outcome.strays > 50, "{name}: premise, {outcome:?}");
        assert_eq!(
            outcome,
            Outcome::clean(plan.units, outcome.strays),
            "{name}"
        );
    }

    #[test]
    fn one_stray_packet_in_a_hundred_costs_nothing() {
        for seed in 1..=8 {
            let p = plan(seed, 15, 1, 1, StraySequence::Random);
            assert_clean("random", p);
        }
    }

    #[test]
    fn strays_in_bursts_cost_nothing() {
        assert_clean("burst of 3", plan(2, 8, 3, 1, StraySequence::Random));
        assert_clean(
            "sequential burst",
            plan(5, 8, 6, 1, StraySequence::Consecutive),
        );
    }

    #[test]
    fn two_stray_sources_cost_nothing() {
        assert_clean("two, random", plan(3, 15, 1, 2, StraySequence::Random));
        assert_clean(
            "two, sequential",
            plan(6, 10, 4, 2, StraySequence::Consecutive),
        );
    }

    #[test]
    fn a_stray_that_shares_the_main_sequence_numbers_costs_nothing() {
        assert_clean("shared", plan(4, 15, 1, 1, StraySequence::SameAsMain));
    }

    #[test]
    fn three_stray_sources_at_three_percent_cost_nothing() {
        assert_clean("many", plan(9, 30, 1, 3, StraySequence::Random));
    }

    const NEW_NAL: u8 = 0x45;
    const NEW: u32 = 7;

    fn restarted(units: u32, at: u32, slices: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        let (mut seq, mut new_seq) = (0u16, 40_000u16);
        for unit in 0..units {
            for k in 0..slices {
                let (ssrc, seq_now, ts) = if unit < at {
                    (MAIN, seq, unit * FRAME_TICKS)
                } else {
                    (NEW, new_seq, 9_000_000 + unit * FRAME_TICKS)
                };
                let mut packet = from_source(ssrc, seq_now, ts, k == slices - 1, k == 0);
                if unit >= at {
                    packet[12] = NEW_NAL;
                }
                packets.push(packet);
                if unit < at {
                    seq = seq.wrapping_add(1);
                } else {
                    new_seq = new_seq.wrapping_add(1);
                }
            }
        }
        packets
    }

    fn probation(n: u8) -> rtp_packet::SourceLimits {
        rtp_packet::SourceLimits::for_profile(broadcast_core::Profile::Headend)
            .with_probation(std::num::NonZeroU8::new(n).unwrap())
    }

    fn with_probation(n: u8) -> RtpStreamDepacketiser {
        RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TRACK,
                RtpMediaKind::H264,
                config_without_parameter_sets("H264"),
                transmux::VIDEO_CLOCK_TIMESCALE,
            )],
            test_harness::collect::rtp_limits()
                .with_max_au_bytes(ROOMY)
                .with_source(probation(n)),
        )
    }

    /// What was emitted, and after which packet each sample came out.
    fn emitted_after(
        mut depack: RtpStreamDepacketiser,
        packets: &[Vec<u8>],
    ) -> (Vec<Vec<u8>>, Vec<usize>) {
        let (mut data, mut at) = (Vec::new(), Vec::new());
        for (n, packet) in packets.iter().enumerate() {
            for sample in depack.push(TRACK, packet).unwrap_or_default() {
                data.push(sample.data.to_vec());
                at.push(n);
            }
        }
        for sample in depack.flush(TRACK).expect("flush") {
            data.push(sample.data.to_vec());
            at.push(packets.len());
        }
        (data, at)
    }

    /// A source that changes for good is followed, whole, with no unit lost;
    /// what it costs is the wait for `probation` packets of it.
    #[test]
    fn a_restart_is_followed_with_no_unit_lost_and_a_bounded_delay() {
        const UNITS: u32 = 60;
        const AT: u32 = 30;
        for (slices, size) in [(4, 28), (1, 7)] {
            let packets = restarted(UNITS, AT, slices);
            let first_new_packet = usize::try_from(AT * slices).unwrap();
            let mut first_new = Vec::new();
            for probation in 1..=4u8 {
                let (data, at) = emitted_after(with_probation(probation), &packets);
                assert_eq!(data.len(), usize::try_from(UNITS).unwrap(), "{probation}");
                assert!(data.iter().all(|d| d.len() == size), "{probation}: whole");
                let new: Vec<usize> = data
                    .iter()
                    .zip(&at)
                    .filter(|(d, _)| d[4] == NEW_NAL)
                    .map(|(_, &at)| at)
                    .collect();
                assert_eq!(new.len(), usize::try_from(UNITS - AT).unwrap());
                first_new.push(new[0] - first_new_packet);
            }
            let delay: Vec<usize> = first_new.iter().map(|at| at - first_new[0]).collect();
            if slices == 1 {
                assert_eq!(
                    delay,
                    [0, 0, 1, 2],
                    "packets later, by probation 1 to 4: a sample comes out on the unit's next packet, which probation 2 already has"
                );
            }
        }
    }

    /// An ordinary stream is the same whatever the probation.
    #[test]
    fn an_ordinary_stream_is_the_same_whatever_the_probation() {
        let (packets, _) = wire(Plan {
            seed: 1,
            units: 300,
            per_thousand: 0,
            burst: 1,
            sources: 1,
            sequence: StraySequence::Random,
        });
        let baseline = emitted_after(with_probation(1), &packets);
        for probation in 2..=8 {
            assert_eq!(emitted_after(with_probation(probation), &packets), baseline);
        }
    }

    /// Every capture in the repository: the same samples, in the same packets,
    /// as with a source taken at its first packet.
    #[test]
    fn the_captures_are_the_same_whatever_the_probation() {
        for capture in sources() {
            let packets: Vec<Vec<u8>> = (0..capture.packets.len())
                .map(|n| capture.wire(n))
                .collect();
            let run = |n: u8| {
                let mut depack = RtpStreamDepacketiser::new(
                    vec![RtpStreamTrack::new(
                        TRACK,
                        capture.kind,
                        capture.config.clone(),
                        transmux::VIDEO_CLOCK_TIMESCALE,
                    )],
                    test_harness::collect::rtp_limits().with_source(probation(n)),
                );
                let mut out = Vec::new();
                for (at, packet) in packets.iter().enumerate() {
                    for s in depack.push(TRACK, packet).expect("push") {
                        out.push((at, s.timing, s.data.to_vec(), s.flags.is_sync));
                    }
                }
                for s in depack.flush(TRACK).expect("flush") {
                    out.push((packets.len(), s.timing, s.data.to_vec(), s.flags.is_sync));
                }
                let mut events = 0;
                while depack.poll_loss_event().is_some() {
                    events += 1;
                }
                (out, events)
            };
            let baseline = run(1);
            assert!(!baseline.0.is_empty(), "{}", capture.name);
            for n in [2, 3, 5] {
                assert!(run(n) == baseline, "{}: probation {n}", capture.name);
            }
        }
    }

    fn bye(ssrc: u32) -> Vec<u8> {
        let mut packet = vec![0x81, 203, 0, 1];
        packet.extend_from_slice(&ssrc.to_be_bytes());
        packet
    }

    /// The goodbye of the followed source hands the stream to the next packet at
    /// once.
    #[test]
    fn a_goodbye_ends_the_wait_of_the_source_that_follows() {
        let new_after = |goodbye: Option<u32>| {
            let packets = restarted(40, 20, 1);
            let at = 20usize;
            let mut depack = with_probation(3);
            let mut first = None;
            for (n, packet) in packets.iter().enumerate() {
                if n == at
                    && let Some(ssrc) = goodbye
                {
                    assert!(depack.push_rtcp(TRACK, &bye(ssrc)));
                }
                for sample in depack.push(TRACK, packet).unwrap_or_default() {
                    if sample.data[4] == NEW_NAL && first.is_none() {
                        first = Some(n - at);
                    }
                }
            }
            first.expect("the new source is followed")
        };
        let without = new_after(None);
        assert_eq!(new_after(Some(55)), without, "another source's goodbye");
        assert_eq!(
            without - new_after(Some(MAIN)),
            1,
            "the wait of 3 packets shows as 1, the unit completing on the next packet anyway"
        );
    }

    /// A goodbye is read wherever it stands in a compound packet, and each one.
    #[test]
    fn a_goodbye_in_a_compound_packet_is_read() {
        let mut compound = vec![0x80, 201, 0, 1, 0, 0, 0, 9];
        compound.extend(bye(55));
        compound.extend(bye(MAIN));
        let packets = restarted(40, 20, 1);
        let at = 20usize;
        let first_new = |compound: Option<&[u8]>| {
            let mut depack = with_probation(3);
            let mut first = None;
            for (n, packet) in packets.iter().enumerate() {
                if n == at
                    && let Some(c) = compound
                {
                    assert!(depack.push_rtcp(TRACK, c));
                }
                for sample in depack.push(TRACK, packet).unwrap_or_default() {
                    if sample.data[4] == NEW_NAL && first.is_none() {
                        first = Some(n);
                    }
                }
            }
            first.expect("followed")
        };
        assert_eq!(first_new(None) - first_new(Some(&compound)), 1);
    }

    /// Two sequential packets of a stray are a restart unless it said goodbye
    /// between them.
    #[test]
    fn a_stray_that_says_goodbye_between_its_packets_is_not_adopted() {
        let run = |goodbye: bool| {
            let mut depack = with_probation(2);
            let mut out = Vec::new();
            let mut push = |depack: &mut RtpStreamDepacketiser, packet: Vec<u8>| {
                out.extend(depack.push(TRACK, &packet).unwrap_or_default());
            };
            let stray = |seq: u16| {
                let mut packet = from_source(STRAY_BASE, seq, 5, true, true);
                packet[12] = STRAY_NAL;
                packet
            };
            for unit in 0..3u16 {
                push(
                    &mut depack,
                    from_source(MAIN, unit, u32::from(unit) * 3000, true, true),
                );
            }
            push(&mut depack, stray(50));
            if goodbye {
                assert!(depack.push_rtcp(TRACK, &bye(STRAY_BASE)));
            }
            push(&mut depack, stray(51));
            for unit in 3..6u16 {
                push(
                    &mut depack,
                    from_source(MAIN, unit, u32::from(unit) * 3000, true, true),
                );
            }
            out.extend(depack.flush(TRACK).expect("flush"));
            let from_stray = out.iter().filter(|s| s.data[4] == STRAY_NAL).count();
            (out.len() - from_stray, from_stray)
        };
        assert_eq!(run(true), (6, 0));
        let (main, from_stray) = run(false);
        assert!(from_stray > 0, "premise: {main} {from_stray}");
    }

    /// Many sources, none of them proving itself, change nothing and hold no more
    /// than the caller's number of packets.
    #[test]
    fn a_flood_of_sources_changes_nothing() {
        let (clean, _) = wire(Plan {
            seed: 11,
            units: 200,
            per_thousand: 0,
            burst: 1,
            sources: 1,
            sequence: StraySequence::Random,
        });
        let mut flooded = clean[..SLICES as usize].to_vec();
        let mut random = Random(77);
        for packet in &clean[SLICES as usize..] {
            for _ in 0..40 {
                let source = u32::try_from(random.below(1 << 30)).unwrap() + STRAY_BASE;
                let seq = u16::try_from(random.below(1 << 16)).unwrap();
                let mut stray = from_source(source, seq, 1, true, true);
                stray[12] = STRAY_NAL;
                flooded.push(stray);
            }
            flooded.push(packet.clone());
        }
        let baseline = emitted_after(with_probation(2), &clean);
        assert_eq!(emitted_after(with_probation(2), &flooded).0, baseline.0);
    }
}
