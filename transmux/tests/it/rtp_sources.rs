//! Several sources (SSRCs) on one RTP track: restarts, strays, two senders at
//! once, loss, reordering, duplicates and RTCP goodbyes, mixed at random from a
//! seed, for every payload format the stream depacketiser reads.
//!
//! Each unit names its source, number and slices, so what comes out can be held
//! against what went in: no unit is cut or mixed, none that arrived is missing
//! without a report, and the output never stops for longer than the bound.

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU8, NonZeroU32};

use broadcast_core::ids::TrackId;
use rtp_packet::SourceLimits;
use rtp_packet::payload::aac;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::{RtpLossEvent, RtpStreamDepacketiser, RtpStreamTrack, sdp_track};

const TRACK: TrackId = TrackId::new(1);
const SILENCE: u32 = 64;
const REORDER_DEPTH: usize = 16;
/// Units a decoder-order stage may hold back beside the reorder buffer.
const HELD_UNITS: usize = 8;
const KINDS: [RtpMediaKind; 3] = [RtpMediaKind::H264, RtpMediaKind::H265, RtpMediaKind::Aac];
const DIGIT: u32 = 200;

struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 11).unwrap() % limit
    }

    fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }
}

fn config(kind: RtpMediaKind) -> CodecConfig {
    let encoding = match kind {
        RtpMediaKind::Aac => {
            return transmux::rtp_sdp::aac_config_from_asc_bytes(vec![0x11, 0x90]).unwrap();
        }
        RtpMediaKind::H265 => "H265/90000",
        _ => {
            "H264/90000\r\na=fmtp:96 packetization-mode=1; \
             sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA=="
        }
    };
    let sdp = format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 {encoding}\r\n"
    );
    let media = rtsp_runtime::sdp::SdpDescription::parse(&sdp)
        .unwrap()
        .medias
        .remove(0);
    sdp_track(&media).unwrap().config
}

fn limits() -> SourceLimits {
    SourceLimits::for_profile(broadcast_core::Profile::Server)
        .with_silence(NonZeroU32::new(SILENCE).unwrap())
}

fn depacketiser(kind: RtpMediaKind, source: SourceLimits) -> RtpStreamDepacketiser {
    let clock = match kind {
        RtpMediaKind::Aac => broadcast_core::timescale!(48_000),
        _ => transmux::VIDEO_CLOCK_TIMESCALE,
    };
    RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(TRACK, kind, config(kind), clock)],
        test_harness::collect::rtp_limits()
            .with_reorder_depth(REORDER_DEPTH)
            .with_source(source),
    )
}

/// What a slice carries of itself: its source, unit and place, no byte zero.
fn mark(ssrc: u32, unit: u32, slice: usize) -> [u8; 4] {
    let byte = |n: u32| u8::try_from(n + 1).unwrap();
    [
        byte(ssrc),
        byte(unit / DIGIT),
        byte(unit % DIGIT),
        byte(u32::try_from(slice).unwrap()),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct UnitId {
    ssrc: u32,
    unit: u32,
}

#[derive(Debug, Clone)]
struct Packet {
    id: UnitId,
    slice: usize,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
enum Wire {
    Rtp(Packet),
    Bye(u32),
}

fn step(kind: RtpMediaKind) -> u32 {
    match kind {
        RtpMediaKind::Aac => 1024,
        _ => 3000,
    }
}

/// Unit `unit` of `ssrc` in `slices` packets.
fn unit(kind: RtpMediaKind, ssrc: u32, first_seq: u16, unit: u32, slices: usize) -> Vec<Wire> {
    let whole: Vec<u8> = (0..slices).flat_map(|k| mark(ssrc, unit, k)).collect();
    (0..slices)
        .map(|slice| {
            let payload = match kind {
                RtpMediaKind::Aac => {
                    let mut payload = aac::au_headers_section(whole.len()).unwrap().to_vec();
                    payload.extend_from_slice(&mark(ssrc, unit, slice));
                    payload
                }
                _ => {
                    let first = if slice == 0 { 0x88 } else { 0x08 };
                    let mut payload = match kind {
                        RtpMediaKind::H265 => vec![0x02, 0x01, first],
                        _ => vec![0x41, first],
                    };
                    payload.extend_from_slice(&mark(ssrc, unit, slice));
                    payload
                }
            };
            let place = unit * u32::try_from(slices).unwrap() + u32::try_from(slice).unwrap();
            let seq = first_seq.wrapping_add(u16::try_from(place).unwrap());
            let timestamp = ssrc.wrapping_mul(1_000_000).wrapping_add(unit * step(kind));
            let marker = slice + 1 == slices;
            let mut bytes = vec![0x80, if marker { 0xE0 } else { 0x60 }];
            bytes.extend_from_slice(&seq.to_be_bytes());
            bytes.extend_from_slice(&timestamp.to_be_bytes());
            bytes.extend_from_slice(&ssrc.to_be_bytes());
            bytes.extend_from_slice(&payload);
            Wire::Rtp(Packet {
                id: UnitId { ssrc, unit },
                slice,
                bytes,
            })
        })
        .collect()
}

fn bye(ssrc: u32) -> Vec<u8> {
    let mut packet = vec![0x81, 203, 0, 1];
    packet.extend_from_slice(&ssrc.to_be_bytes());
    packet
}

/// The marks an emitted sample carries, in order.
fn marks(kind: RtpMediaKind, data: &[u8]) -> Vec<[u8; 4]> {
    if kind == RtpMediaKind::Aac {
        return data.chunks(4).map(|c| c.try_into().unwrap()).collect();
    }
    let mut rest = data;
    let mut out = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let (nal, next) = after.split_at(u32::from_be_bytes(*length) as usize);
        out.push(nal[nal.len() - 4..].try_into().unwrap());
        rest = next;
    }
    out
}

#[derive(Debug, Default)]
struct Outcome {
    emitted: BTreeSet<UnitId>,
    order: Vec<UnitId>,
    longest_wait: usize,
    dropped_units: usize,
    discarded: BTreeMap<u32, u32>,
    gaps: usize,
}

fn play(kind: RtpMediaKind, source: SourceLimits, slices: usize, wire: &[Wire]) -> Outcome {
    let mut depacketiser = depacketiser(kind, source);
    let mut outcome = Outcome::default();
    let mut waiting = 0;
    let mut judge = |samples: Vec<transmux::Sample>| {
        for sample in &samples {
            let marks = marks(kind, &sample.data);
            let id = UnitId {
                ssrc: u32::from(marks[0][0]) - 1,
                unit: (u32::from(marks[0][1]) - 1) * DIGIT + u32::from(marks[0][2]) - 1,
            };
            let whole: Vec<[u8; 4]> = (0..slices).map(|k| mark(id.ssrc, id.unit, k)).collect();
            assert_eq!(marks, whole, "a cut or mixed unit came out");
            assert!(outcome.emitted.insert(id), "{id:?} came out twice");
            outcome.order.push(id);
        }
        !samples.is_empty()
    };
    let mut longest = 0;
    for event in wire {
        match event {
            Wire::Bye(ssrc) => assert!(depacketiser.push_rtcp(TRACK, &bye(*ssrc))),
            Wire::Rtp(packet) => {
                waiting += 1;
                if judge(depacketiser.push(TRACK, &packet.bytes).unwrap()) {
                    waiting = 0;
                }
                longest = longest.max(waiting);
            }
        }
    }
    judge(depacketiser.flush(TRACK).unwrap());
    outcome.longest_wait = longest;
    while let Some(event) = depacketiser.poll_loss_event() {
        match event {
            RtpLossEvent::DroppedAccessUnit { .. } => outcome.dropped_units += 1,
            RtpLossEvent::SequenceGap { .. } => outcome.gaps += 1,
            RtpLossEvent::SourcePacketsDiscarded { ssrc, packets, .. } => {
                *outcome.discarded.entry(ssrc).or_default() += packets;
            }
            _ => {}
        }
    }
    outcome
}

fn run_of(kind: RtpMediaKind, ssrc: u32, units: std::ops::Range<u32>, slices: usize) -> Vec<Wire> {
    let first_seq = u16::try_from(ssrc * 13_001 % 65_536).unwrap();
    units
        .flat_map(|n| unit(kind, ssrc, first_seq, n, slices))
        .collect()
}

/// `a` and `b` in turn, `run` packets at a time.
fn in_turn(a: Vec<Wire>, b: Vec<Wire>, run: usize) -> Vec<Wire> {
    let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
    let mut out = Vec::new();
    while a.peek().is_some() || b.peek().is_some() {
        out.extend(a.by_ref().take(run));
        out.extend(b.by_ref().take(run));
    }
    out
}

/// What a network does to `wire`, in percent of packets.
#[derive(Debug, Clone, Copy, Default)]
struct Faults {
    lost: usize,
    swapped: usize,
    repeated: usize,
}

fn carry(wire: Vec<Wire>, faults: Faults, random: &mut Random) -> Vec<Wire> {
    let mut out: Vec<Wire> = Vec::new();
    for event in wire {
        if random.percent(faults.lost) && matches!(event, Wire::Rtp(_)) {
            continue;
        }
        let again = random.percent(faults.repeated).then(|| event.clone());
        out.push(event);
        out.extend(again);
    }
    let mut at = 1;
    while at < out.len() {
        if random.percent(faults.swapped) {
            out.swap(at - 1, at);
            at += 1;
        }
        at += 1;
    }
    out
}

fn arrived(wire: &[Wire]) -> BTreeMap<UnitId, BTreeSet<usize>> {
    let mut units: BTreeMap<UnitId, BTreeSet<usize>> = BTreeMap::new();
    for event in wire {
        if let Wire::Rtp(packet) = event {
            units.entry(packet.id).or_default().insert(packet.slice);
        }
    }
    units
}

/// Every unit that arrived whole or in part and did not come out is explained:
/// by a dropped unit, by a discarded packet of its source, or, one for each time
/// a source is taken up, by packets that came before the first one used.
fn assert_accounted(outcome: &Outcome, wire: &[Wire], context: &str) {
    let missing = arrived(wire)
        .keys()
        .filter(|id| !outcome.emitted.contains(id))
        .count();
    let changes = 1 + outcome
        .order
        .windows(2)
        .filter(|pair| pair[0].ssrc != pair[1].ssrc)
        .count();
    let discarded: u32 = outcome.discarded.values().sum();
    assert!(
        missing <= outcome.dropped_units + discarded as usize + changes,
        "{context}: {missing} units gone, {} dropped, {discarded} packets discarded, {changes} changes",
        outcome.dropped_units,
    );
}

fn scenario(kind: RtpMediaKind, slices: usize, random: &mut Random) -> (Vec<Wire>, usize) {
    let mut wire = Vec::new();
    let mut started = 0;
    let lives = 2 + random.below(3);
    for life in 0..lives {
        let ssrc = u32::try_from(1 + life).unwrap();
        let units = u32::try_from(40 + random.below(80)).unwrap();
        let mut run = run_of(kind, ssrc, started..started + units, slices);
        if random.percent(50) {
            let at = run.len() - random.below(3);
            run.insert(at, Wire::Bye(ssrc));
        }
        if random.percent(30) {
            run.insert(random.below(run.len()), Wire::Bye(ssrc));
        }
        let overlap = [0, 0, 1, 3, 30][random.below(5)].min(wire.len());
        let tail = wire.split_off(wire.len() - overlap);
        let beside = run.split_off(overlap.min(run.len()));
        wire.extend(in_turn(tail, run, 1));
        wire.extend(beside);
        started += units;
    }
    let mut strays = 0;
    let share = [0, 1, 5][random.below(3)];
    let mut out = Vec::new();
    for event in wire {
        if random.percent(share) {
            let source = u32::try_from(20 + random.below(5)).unwrap();
            let number = u32::try_from(1000 + strays).unwrap();
            let seq = u16::try_from(random.below(1 << 16)).unwrap();
            let mut stray = unit(kind, source, seq, number, 1).remove(0);
            if let (Wire::Rtp(packet), true) = (&mut stray, slices > 1) {
                *packet = whole_in_one(kind, packet, slices);
            }
            out.push(stray);
            strays += 1;
        }
        out.push(event);
    }
    (out, strays)
}

/// A stray that is a unit of `slices` slices would be cut by itself; for an audio
/// packet that holds one whole unit all slices go into it.
fn whole_in_one(kind: RtpMediaKind, packet: &Packet, slices: usize) -> Packet {
    let UnitId { ssrc, unit } = packet.id;
    let whole: Vec<[u8; 4]> = (0..slices).map(|k| mark(ssrc, unit, k)).collect();
    let mut bytes = packet.bytes[..12].to_vec();
    match kind {
        RtpMediaKind::Aac => {
            bytes.extend(aac::au_headers_section(whole.len() * 4).unwrap());
            bytes.extend(whole.concat());
        }
        _ => {
            type Slice = fn(usize) -> Vec<u8>;
            let (stap, nal): (&[u8], Slice) = match kind {
                RtpMediaKind::H265 => (&[0x60, 0x01], |k| {
                    vec![0x02, 0x01, if k == 0 { 0x88 } else { 0x08 }]
                }),
                _ => (&[0x58], |k| vec![0x41, if k == 0 { 0x88 } else { 0x08 }]),
            };
            bytes.extend_from_slice(stap);
            for (k, mark) in whole.iter().enumerate() {
                let mut one = nal(k);
                one.extend_from_slice(mark);
                bytes.extend(u16::try_from(one.len()).unwrap().to_be_bytes());
                bytes.extend(one);
            }
        }
    }
    Packet {
        id: packet.id,
        slice: 0,
        bytes,
    }
}

#[test]
fn whatever_is_mixed_nothing_is_cut_nothing_stalls_and_every_loss_is_told() {
    for kind in KINDS {
        for seed in 0..400u64 {
            let mut random = Random::new(seed);
            let slices = [1, 2, 4][random.below(3)];
            let (wire, _) = scenario(kind, slices, &mut random);
            let faults = Faults {
                lost: [0, 0, 2, 10][random.below(4)],
                swapped: [0, 0, 10, 60, 100][random.below(5)],
                repeated: [0, 0, 5, 100][random.below(4)],
            };
            let wire = carry(wire, faults, &mut random);
            let context = format!("{kind:?} seed {seed}, {slices} slices, {faults:?}");
            let outcome = play(kind, limits(), slices, &wire);
            assert_accounted(&outcome, &wire, &context);
            if slices == 1 {
                let bound = 2 * (SILENCE as usize + REORDER_DEPTH + HELD_UNITS);
                assert!(
                    outcome.longest_wait <= bound,
                    "{context}: nothing for {} packets",
                    outcome.longest_wait
                );
            }
        }
    }
}

/// Without loss a restart costs no unit, whatever the order its packets come in,
/// and is seen within a few packets.
#[test]
fn a_restart_loses_no_unit_when_no_packet_is_lost() {
    for kind in KINDS {
        for slices in [1, 4] {
            for (name, faults) in [
                ("clean", Faults::default()),
                (
                    "repeated",
                    Faults {
                        repeated: 100,
                        ..Faults::default()
                    },
                ),
            ] {
                let mut wire = run_of(kind, 1, 0..50, slices);
                wire.extend(run_of(kind, 2, 50..150, slices));
                let wire = carry(wire, faults, &mut Random::new(1));
                let outcome = play(kind, limits(), slices, &wire);
                let context = format!("{kind:?} {slices} {name}");
                assert_eq!(outcome.emitted.len(), 150, "{context}");
                assert!(outcome.discarded.is_empty(), "{context}");
                let delay = if faults.repeated == 0 { 1 } else { 3 };
                let single = carry(run_of(kind, 1, 0..150, slices), faults, &mut Random::new(1));
                let usual = play(kind, limits(), slices, &single).longest_wait;
                assert!(outcome.longest_wait <= usual + delay, "{context}");
            }
        }
    }
}

/// The two that never recovered: every pair of the new source swapped, and two
/// new sources packet by packet.
#[test]
fn a_dead_source_never_stalls_the_track() {
    for kind in KINDS {
        for slices in [1, 4] {
            let mut wire = run_of(kind, 1, 0..20, slices);
            let mut new = run_of(kind, 2, 20..220, slices);
            for pair in new.chunks_mut(2) {
                pair.reverse();
            }
            wire.extend(new);
            let outcome = play(kind, limits(), slices, &wire);
            assert!(outcome.emitted.len() >= 219, "{kind:?} {slices}: swapped");
            let usual = play(kind, limits(), slices, &run_of(kind, 1, 0..50, slices)).longest_wait;
            assert!(
                outcome.longest_wait <= usual + 6,
                "{kind:?} {slices}: swapped"
            );

            let mut wire = run_of(kind, 1, 0..20, slices);
            wire.extend(in_turn(
                run_of(kind, 2, 20..220, slices),
                run_of(kind, 3, 20..220, slices),
                1,
            ));
            let outcome = play(kind, limits(), slices, &wire);
            let followed = outcome.emitted.iter().filter(|id| id.ssrc == 2).count();
            assert_eq!(followed, 200, "{kind:?} {slices}: two at once");
            assert!(
                outcome.longest_wait <= 2 * usual + 6,
                "{kind:?} {slices}: two at once"
            );
            assert_accounted(&outcome, &wire, "two at once");
        }
    }
}

/// A second full stream on the port: one is followed, whole, and changes stop.
#[test]
fn of_two_full_streams_one_is_followed_and_the_other_reported() {
    for kind in KINDS {
        for slices in [1, 4] {
            for run in [1, 2, 3, 4, 8] {
                let wire = in_turn(
                    run_of(kind, 1, 0..400, slices),
                    run_of(kind, 2, 0..400, slices),
                    run,
                );
                let outcome = play(kind, limits(), slices, &wire);
                let context = format!("{kind:?} {slices} slices, {run} at a time");
                let last = outcome.order.last().unwrap().ssrc;
                let changes = outcome
                    .order
                    .windows(2)
                    .filter(|pair| pair[0].ssrc != pair[1].ssrc)
                    .count();
                assert!(changes <= 6, "{context}: {changes} changes");
                let followed = outcome.emitted.iter().filter(|id| id.ssrc == last).count();
                assert!(followed >= 380, "{context}: {followed} of 400");
                assert_accounted(&outcome, &wire, &context);
                assert!(outcome.discarded.contains_key(&(3 - last)), "{context}");
            }
        }
    }
}

/// A goodbye, true or forged, costs the source that goes on sending nothing.
#[test]
fn a_goodbye_costs_the_followed_source_nothing() {
    for kind in KINDS {
        for slices in [1, 4] {
            let clean = run_of(kind, 1, 0..100, slices);
            let want = play(kind, limits(), slices, &clean).order;
            assert_eq!(want.len(), 100);
            for every in [1, 3, 10] {
                let mut forged = Vec::new();
                for (n, packet) in clean.iter().enumerate() {
                    if n % every == 0 {
                        forged.push(Wire::Bye(1));
                    }
                    forged.push(packet.clone());
                }
                let swapped = Faults {
                    swapped: 40,
                    ..Faults::default()
                };
                let outcome = play(kind, limits(), slices, &forged);
                assert_eq!(outcome.order, want, "{kind:?} {slices} every {every}");
                assert_eq!((outcome.dropped_units, outcome.gaps), (0, 0));
                let mut start = forged[..8].to_vec();
                start.extend(carry(forged[8..].to_vec(), swapped, &mut Random::new(5)));
                let outcome = play(kind, limits(), slices, &start);
                assert_eq!(outcome.order, want, "{kind:?} {slices} {every} reordered");
            }
        }
    }
}

/// The last packets before the end are of a source that never got to prove
/// itself: they come out, and one the followed source outlived does not.
#[test]
fn a_restart_just_before_the_end_is_not_lost() {
    let slow = limits().with_probation(NonZeroU8::new(5).unwrap());
    for kind in KINDS {
        let mut wire = run_of(kind, 1, 0..20, 1);
        wire.extend(run_of(kind, 3, 0..1, 1));
        wire.extend(run_of(kind, 1, 20..21, 1));
        wire.extend(run_of(kind, 2, 21..23, 1));
        let outcome = play(kind, slow, 1, &wire);
        assert_eq!(outcome.order.len(), 23, "{kind:?}");
        assert_eq!(outcome.order[22].ssrc, 2);
        assert_eq!(outcome.discarded, BTreeMap::from([(3, 1)]));
    }
}

/// What the reorder buffer held of the old source comes out before the new one.
#[test]
fn a_restart_delivers_what_waited_behind_a_hole() {
    for kind in KINDS {
        let mut wire = run_of(kind, 1, 0..20, 1);
        wire.remove(17);
        wire.extend(run_of(kind, 2, 20..30, 1));
        let outcome = play(kind, limits(), 1, &wire);
        assert_eq!(outcome.emitted.len(), 29, "{kind:?}");
        assert_eq!(outcome.gaps, 1);
    }
}

fn h264(ssrc: u32, seq: u16, timestamp: u32, marker: bool, nal: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x80, if marker { 0xE0 } else { 0x60 }];
    bytes.extend_from_slice(&seq.to_be_bytes());
    bytes.extend_from_slice(&timestamp.to_be_bytes());
    bytes.extend_from_slice(&ssrc.to_be_bytes());
    bytes.extend_from_slice(nal);
    bytes
}

const SPS: [u8; 6] = [0x67, 0x42, 0x00, 0x1E, 0xAA, 0xBB];
const PPS: [u8; 4] = [0x68, 0xCE, 0x3C, 0x81];

/// The new source's IDR picture in the packets `order` names (0 SPS, 1 PPS, 2 and
/// 3 slices): whether it came out with the SPS, as a sync sample, and reported as
/// unproven.
fn first_picture_of_a_restart(order: &[usize]) -> (bool, bool, bool) {
    let mut depacketiser = depacketiser(RtpMediaKind::H264, limits());
    let mut samples = Vec::new();
    for wire in run_of(RtpMediaKind::H264, 1, 0..5, 2) {
        let Wire::Rtp(packet) = wire else { continue };
        samples.extend(depacketiser.push(TRACK, &packet.bytes).unwrap());
    }
    let picture = [
        h264(2, 9000, 7_000_000, false, &SPS),
        h264(2, 9001, 7_000_000, false, &PPS),
        h264(2, 9002, 7_000_000, false, &[0x65, 0x88, 1, 1]),
        h264(2, 9003, 7_000_000, true, &[0x65, 0x08, 1, 2]),
    ];
    for &n in order {
        samples.extend(depacketiser.push(TRACK, &picture[n]).unwrap());
    }
    for (n, marker) in [(4u16, false), (5, true)] {
        let nal = [0x41, if marker { 0x08 } else { 0x88 }, 2, 2];
        let packet = h264(2, 9000 + n, 7_003_000, marker, &nal);
        samples.extend(depacketiser.push(TRACK, &packet).unwrap());
    }
    samples.extend(depacketiser.flush(TRACK).unwrap());
    let sample = samples
        .iter()
        .find(|s| s.data.windows(2).any(|w| w == [0x65, 0x88]))
        .expect("the picture comes out");
    let mut unproven = false;
    while let Some(event) = depacketiser.poll_loss_event() {
        unproven |= matches!(event, RtpLossEvent::UnprovenAccessUnitStart { .. });
    }
    (
        sample.data.windows(2).any(|w| w == [0x67, 0x42]),
        sample.flags.is_sync,
        unproven,
    )
}

#[test]
fn the_first_picture_of_a_restart_keeps_its_parameter_sets_or_says_so() {
    assert_eq!(
        first_picture_of_a_restart(&[0, 1, 2, 3]),
        (true, true, false)
    );
    assert_eq!(
        first_picture_of_a_restart(&[1, 0, 2, 3]),
        (true, true, false)
    );
    assert_eq!(
        first_picture_of_a_restart(&[0, 2, 1, 3]),
        (true, true, false)
    );
    assert_eq!(
        first_picture_of_a_restart(&[1, 2, 0, 3]),
        (false, false, true),
        "the late one shows what is missing"
    );
}

/// A source that is taken up again, or lost packets on probation, may have lost
/// what goes before its first picture's slices.
#[test]
fn a_source_that_comes_back_has_an_unproven_first_unit() {
    let kind = RtpMediaKind::H264;
    let unproven = |wire: &[Wire]| {
        let mut depacketiser = depacketiser(kind, limits());
        for event in wire {
            if let Wire::Rtp(packet) = event {
                depacketiser.push(TRACK, &packet.bytes).unwrap();
            }
        }
        depacketiser.flush(TRACK).unwrap();
        std::iter::from_fn(|| depacketiser.poll_loss_event())
            .filter(|e| matches!(e, RtpLossEvent::UnprovenAccessUnitStart { .. }))
            .count()
    };
    let mut wire = run_of(kind, 1, 0..10, 1);
    wire.extend(run_of(kind, 2, 10..20, 1));
    assert_eq!(unproven(&wire), 0, "a new source");
    wire.extend(run_of(kind, 1, 20..30, 1));
    assert_eq!(unproven(&wire), 1, "an earlier one");
}

/// Every BYE in the datagram counts, and none of one that is not valid RTCP.
#[test]
fn every_source_a_valid_goodbye_names_is_read() {
    let names_both = {
        let mut packet = vec![0x82, 203, 0, 2];
        packet.extend_from_slice(&77u32.to_be_bytes());
        packet.extend_from_slice(&1u32.to_be_bytes());
        packet
    };
    let mut truncated = bye(1);
    truncated.extend_from_slice(&[0x80, 201, 0, 9, 0]);
    let slow = limits().with_probation(NonZeroU8::new(5).unwrap());
    let taken_after = |rtcp: &[u8], valid: bool| {
        let mut depacketiser = depacketiser(RtpMediaKind::Aac, slow);
        for wire in run_of(RtpMediaKind::Aac, 1, 0..10, 1) {
            let Wire::Rtp(packet) = wire else { continue };
            depacketiser.push(TRACK, &packet.bytes).unwrap();
        }
        assert_eq!(depacketiser.push_rtcp(TRACK, rtcp), valid);
        let new = run_of(RtpMediaKind::Aac, 2, 10..20, 1);
        new.iter()
            .position(|wire| {
                let Wire::Rtp(packet) = wire else {
                    return false;
                };
                let samples = depacketiser.push(TRACK, &packet.bytes).unwrap();
                samples.iter().any(|s| s.data[0] == 3)
            })
            .unwrap()
    };
    let without = taken_after(&bye(77), true);
    assert_eq!(taken_after(&names_both, true) + 3, without);
    assert_eq!(taken_after(&truncated, false), without);
}

/// Discards of one source in a row are one event, so a second full stream does
/// not push the losses out of the log.
#[test]
fn discards_in_a_row_are_one_event() {
    let kind = RtpMediaKind::Aac;
    let wire = in_turn(run_of(kind, 1, 0..2000, 1), run_of(kind, 2, 0..2000, 1), 1);
    let mut depacketiser = depacketiser(kind, limits());
    for event in &wire {
        let Wire::Rtp(packet) = event else { continue };
        depacketiser.push(TRACK, &packet.bytes).unwrap();
    }
    depacketiser.flush(TRACK).unwrap();
    let events: Vec<_> = std::iter::from_fn(|| depacketiser.poll_loss_event()).collect();
    assert_eq!(
        events,
        [RtpLossEvent::SourcePacketsDiscarded {
            track_id: TRACK,
            ssrc: 2,
            packets: 2000
        }]
    );
}

fn sender_report(ssrc: u32, seconds: u32, rtp: u32) -> Vec<u8> {
    let mut packet = vec![0x80, 200, 0, 6];
    for word in [ssrc, seconds, 0, rtp, 0, 0] {
        packet.extend_from_slice(&word.to_be_bytes());
    }
    packet
}

/// Two AAC tracks whose clocks a Sender Report each ties to the wallclock: a
/// report of another SSRC than the followed one does not move the mapping, and
/// is used when that source takes over.
#[test]
fn a_report_of_another_source_does_not_move_the_wallclock() {
    const OTHER: TrackId = TrackId::new(2);
    let kind = RtpMediaKind::Aac;
    let clock = broadcast_core::timescale!(48_000);
    let timed =
        |reports: &[(u32, u32)], during: &[(u32, u32)], late: &[(u32, u32)], restart: bool| {
            let report_of = |ssrc: u32, seconds: u32| sender_report(ssrc, seconds, 1_000_000);
            let mut depacketiser = RtpStreamDepacketiser::new(
                [TRACK, OTHER]
                    .map(|id| RtpStreamTrack::new(id, kind, config(kind), clock))
                    .into(),
                test_harness::collect::rtp_limits().with_source(limits()),
            );
            for id in [TRACK, OTHER] {
                for wire in run_of(kind, 1, 0..5, 1) {
                    let Wire::Rtp(packet) = wire else { continue };
                    depacketiser.push(id, &packet.bytes).unwrap();
                }
            }
            depacketiser.push_rtcp(OTHER, &sender_report(1, 100, 1_000_000));
            for &(ssrc, seconds) in reports {
                let report = report_of(ssrc, seconds);
                assert!(depacketiser.push_rtcp(TRACK, &report));
            }
            if restart {
                for (n, wire) in run_of(kind, 2, 0..5, 1).into_iter().enumerate() {
                    let Wire::Rtp(packet) = wire else { continue };
                    depacketiser.push(TRACK, &packet.bytes).unwrap();
                    if n == 0 {
                        for &(ssrc, seconds) in during {
                            assert!(depacketiser.push_rtcp(TRACK, &report_of(ssrc, seconds)));
                        }
                    }
                }
            }
            for &(ssrc, seconds) in late {
                assert!(depacketiser.push_rtcp(TRACK, &report_of(ssrc, seconds)));
            }
            let times = depacketiser.sync_start_decode_times();
            times.iter().find(|(id, _)| *id == TRACK).unwrap().1
        };
    let offset = |reports: &[(u32, u32)], restart: bool| timed(reports, &[], &[], restart);
    let second = 48_000;
    assert_eq!(offset(&[(1, 102)], false), 2 * second);
    assert_eq!(
        offset(&[(1, 102), (9, 500)], false),
        2 * second,
        "a stray's"
    );
    assert_eq!(offset(&[(1, 102), (1, 103)], false), 3 * second, "its own");
    assert_eq!(
        offset(&[(9, 105)], false),
        5 * second,
        "the only one there is"
    );
    assert_eq!(offset(&[(9, 105), (1, 102)], false), 2 * second);
    assert_eq!(
        offset(&[(1, 102), (2, 107)], true),
        7 * second,
        "the new one's"
    );
    assert_eq!(
        offset(&[(2, 107)], true),
        7 * second,
        "the new one's, when the old one never reported"
    );
    assert_eq!(
        timed(&[(1, 102)], &[(2, 107)], &[], true),
        7 * second,
        "the new one's, while it is on probation"
    );
    assert_eq!(
        timed(&[(1, 102)], &[], &[(2, 107)], true),
        7 * second,
        "the new one's, once followed"
    );
    assert_eq!(
        timed(&[(1, 102), (2, 105), (2, 107)], &[], &[], true),
        7 * second,
        "the latest of two of the new one"
    );
    assert_eq!(
        timed(&[(1, 102), (2, 107)], &[], &[(1, 900)], true),
        7 * second,
        "the old one's, after the change"
    );
    assert_eq!(
        timed(&[(2, 107)], &[], &[], false),
        7 * second,
        "before the change, the only one there is"
    );
    assert_eq!(
        timed(&[], &[(2, 107)], &[], true),
        7 * second,
        "the new one's, while on probation, when the old one never reported"
    );
}

/// With one packet to a unit and nothing lost, swapped or repeated on the way,
/// every packet that arrived is delivered, discarded or a unit told dropped:
/// none is counted twice and none is missing.
#[test]
fn every_packet_sent_is_delivered_or_reported_exactly_once() {
    for kind in KINDS {
        for seed in 0..400u64 {
            let mut random = Random::new(seed);
            let (wire, _) = scenario(kind, 1, &mut random);
            let arrived = arrived(&wire).len();
            let outcome = play(kind, limits(), 1, &wire);
            let discarded: u32 = outcome.discarded.values().sum();
            assert_eq!(
                arrived,
                outcome.emitted.len() + discarded as usize + outcome.dropped_units,
                "{kind:?} seed {seed}: {} delivered, {discarded} discarded, {} dropped",
                outcome.emitted.len(),
                outcome.dropped_units,
            );
        }
    }
}

const OLD_UNITS: u32 = 40;
const NEW_UNITS: u32 = 60;
const WRAP: u64 = 1 << 32;

/// Wire positions to timestamp positions: video with two reordered pictures
/// between its references, or in order.
fn presentation_slot(position: u32, reordered: bool) -> u32 {
    const GROUP: u32 = 4;
    const SLOTS: [u32; 4] = [0, 3, 1, 2];
    if reordered {
        position / GROUP * GROUP + SLOTS[(position % GROUP) as usize]
    } else {
        position
    }
}

/// `count` single-packet units of `ssrc`, numbered from `first`, the n-th
/// stamped `base` plus its presentation slot.
fn stamped_run(
    kind: RtpMediaKind,
    ssrc: u32,
    first: u32,
    count: u32,
    base: u64,
    reordered: bool,
    spacing: u64,
) -> Vec<Wire> {
    let first_seq = u16::try_from(ssrc * 13_001 % 65_536).unwrap();
    (0..count)
        .flat_map(|n| {
            let slot = u64::from(presentation_slot(n, reordered)) * u64::from(step(kind)) * spacing;
            let stamp = u32::try_from((base + slot) % WRAP).unwrap();
            unit(kind, ssrc, first_seq, first + n, 1)
                .into_iter()
                .map(move |wire| match wire {
                    Wire::Rtp(mut packet) => {
                        packet.bytes[4..8].copy_from_slice(&stamp.to_be_bytes());
                        Wire::Rtp(packet)
                    }
                    other => other,
                })
        })
        .collect()
}

struct Seen {
    id: UnitId,
    pts: i64,
    dts: i64,
    after: usize,
}

fn trace(kind: RtpMediaKind, wire: &[Wire]) -> (Vec<Seen>, usize) {
    let mut depacketiser = depacketiser(kind, limits());
    let mut seen = Vec::new();
    let mut note = |samples: Vec<transmux::Sample>, after: usize| {
        for sample in samples {
            let marks = marks(kind, &sample.data);
            let timing = sample.timing.unwrap();
            seen.push(Seen {
                id: UnitId {
                    ssrc: u32::from(marks[0][0]) - 1,
                    unit: (u32::from(marks[0][1]) - 1) * DIGIT + u32::from(marks[0][2]) - 1,
                },
                pts: timing.pts().unwrap(),
                dts: timing.dts().unwrap(),
                after,
            });
        }
    };
    let mut pushed = 0;
    for event in wire {
        if let Wire::Rtp(packet) = event {
            pushed += 1;
            note(depacketiser.push(TRACK, &packet.bytes).unwrap(), pushed);
        }
    }
    note(depacketiser.flush(TRACK).unwrap(), pushed + 1);
    (seen, pushed)
}

struct Change {
    name: &'static str,
    old_start: fn() -> u64,
    new_base: fn(old_last: u64, step: u64) -> u64,
}

const CHANGES: [Change; 12] = [
    Change {
        name: "a shared clock, one frame later, after a wrap",
        old_start: || WRAP - 50_000,
        new_base: |last, step| (last + step) % WRAP,
    },
    Change {
        name: "a shared clock, a few frames later, after a wrap",
        old_start: || WRAP - 50_000,
        new_base: |last, step| (last + 4 * step) % WRAP,
    },
    Change {
        name: "a shared clock, one frame later, before a wrap",
        old_start: || WRAP - 500_000,
        new_base: |last, step| last + step,
    },
    Change {
        name: "a shared clock, a few frames later, just past a wrap",
        old_start: || WRAP - 130_000,
        new_base: |last, step| (last + 4 * step) % WRAP,
    },
    Change {
        name: "a little earlier",
        old_start: || 10_000_000,
        new_base: |last, _| last - 30_000,
    },
    Change {
        name: "far earlier",
        old_start: || 10_000_000,
        new_base: |last, _| (last + WRAP - 1_500_000_000) % WRAP,
    },
    Change {
        name: "a little later",
        old_start: || 10_000_000,
        new_base: |last, _| last + 30_000,
    },
    Change {
        name: "far later",
        old_start: || 10_000_000,
        new_base: |last, _| last + 1_500_000_000,
    },
    Change {
        name: "after a wrap it did not reach",
        old_start: || WRAP - 200_000,
        new_base: |_, _| 5_000,
    },
    Change {
        name: "before a wrap the old one passed",
        old_start: || WRAP - 60_000,
        new_base: |_, _| WRAP - 300_000,
    },
    Change {
        name: "a little later across a wrap",
        old_start: || WRAP - 130_000,
        new_base: |last, _| (last + 20_000) % WRAP,
    },
    Change {
        name: "a little earlier, before a wrap",
        old_start: || WRAP - 90_000,
        new_base: |last, _| (last + WRAP - 40_000) % WRAP,
    },
];

/// How many packets after the one that completed each unit it came out, for the
/// units numbered from `first_unit`, after `before` packets of others.
fn lags(seen: &[Seen], first_unit: u32, before: u32) -> Vec<(UnitId, usize)> {
    seen.iter()
        .filter(|s| s.id.unit >= first_unit)
        .map(|s| {
            let fed = usize::try_from(s.id.unit - first_unit + before).unwrap() + 1;
            (s.id, s.after.saturating_sub(fed))
        })
        .collect()
}

/// How the old and the new source send: whether pictures are reordered, and how
/// many frame periods apart the units of the new one are.
#[derive(Clone, Copy, Debug)]
struct Sending {
    old_reordered: bool,
    new_reordered: bool,
    new_spacing: u64,
}

/// Where each stamp in turn is placed on the unwrapped timeline when every one
/// takes the epoch nearest the one before it (RFC 3550 App. A.1, written from
/// the rule). The first takes the epoch nearest `near`, or its own when that
/// would lie below zero, and none after it goes below zero.
fn unwrapped_by_rule(stamps: &[u64], near: Option<i128>) -> Vec<i128> {
    let space = i128::from(WRAP);
    let nearest = |reference: i128, stamp: i128| {
        stamp + (reference - stamp + space / 2).div_euclid(space) * space
    };
    let mut previous = None;
    stamps
        .iter()
        .map(|&stamp| {
            let stamp = i128::from(stamp);
            let placed = match (previous, near) {
                (Some(reference), _) => nearest(reference, stamp).max(0),
                (None, Some(reference)) => Some(nearest(reference, stamp))
                    .filter(|placed| *placed >= 0)
                    .unwrap_or(stamp),
                (None, None) => stamp,
            };
            previous = Some(placed);
            placed
        })
        .collect()
}

fn stamps_of(kind: RtpMediaKind, base: u64, count: u32, reordered: bool, spacing: u64) -> Vec<u64> {
    (0..count)
        .map(|n| {
            let slot = u64::from(presentation_slot(n, reordered)) * u64::from(step(kind)) * spacing;
            (base + slot) % WRAP
        })
        .collect()
}

/// What is wrong, if anything, with the way `kind` leaves one source for another.
fn change_problems(kind: RtpMediaKind, sending: Sending, change: &Change) -> Vec<String> {
    let context = format!("{kind:?} {sending:?}, {}", change.name);
    let mut problems = Vec::new();
    let old_start = (change.old_start)();
    let old_last = old_start + u64::from(OLD_UNITS - 1) * u64::from(step(kind));
    let new_base = (change.new_base)(old_last % WRAP, u64::from(step(kind)));
    let old = stamped_run(kind, 1, 0, OLD_UNITS, old_start, sending.old_reordered, 1);
    let new = stamped_run(
        kind,
        2,
        OLD_UNITS,
        NEW_UNITS,
        new_base,
        sending.new_reordered,
        sending.new_spacing,
    );
    let (alone, _) = trace(kind, &new);
    let mut wire = old;
    wire.extend(new);
    let (seen, _) = trace(kind, &wire);

    let first_new = seen
        .iter()
        .position(|s| s.id.ssrc == 2)
        .unwrap_or(seen.len());
    if seen[first_new..].iter().any(|s| s.id.ssrc != 2) || first_new != OLD_UNITS as usize {
        problems.push(format!(
            "{context}: the old source's units do not all come out first"
        ));
    }
    let new_seen = &seen[first_new..];
    if new_seen.len() != alone.len() {
        problems.push(format!(
            "{context}: {} units came out, {} alone",
            new_seen.len(),
            alone.len()
        ));
        return problems;
    }
    let old_stamps = stamps_of(kind, old_start, OLD_UNITS, sending.old_reordered, 1);
    let old_last_placed = unwrapped_by_rule(&old_stamps, None).pop();
    let new_stamps = stamps_of(
        kind,
        new_base,
        NEW_UNITS,
        sending.new_reordered,
        sending.new_spacing,
    );
    let placed = unwrapped_by_rule(&new_stamps, old_last_placed);
    for (got, want) in new_seen.iter().zip(&alone) {
        let index = usize::try_from(got.id.unit - OLD_UNITS).unwrap();
        if got.id != want.id || i128::from(got.pts) != placed[index] {
            problems.push(format!(
                "{context}: {:?} is presented at {}, the nearest epoch to the old source puts it at {}",
                got.id, got.pts, placed[index]
            ));
            break;
        }
    }
    let learned_less = !sending.old_reordered && sending.new_reordered;
    if let Some(at) = new_seen.iter().find(|s| !learned_less && s.dts > s.pts) {
        problems.push(format!(
            "{context}: {:?} is decoded at {}, after its presentation at {}",
            at.id, at.dts, at.pts
        ));
    }
    if let Some(pair) = new_seen.windows(2).find(|pair| pair[1].dts < pair[0].dts) {
        problems.push(format!(
            "{context}: {:?} is decoded at {}, before {:?} at {}",
            pair[1].id, pair[1].dts, pair[0].id, pair[0].dts
        ));
    }
    let takeover = new_seen.iter().map(|s| s.after).min().unwrap_or(0);
    let start_lag = lags(&alone, OLD_UNITS, 0)
        .into_iter()
        .map(|(_, lag)| lag)
        .max()
        .unwrap_or(0);
    let held = lags(&seen, OLD_UNITS, OLD_UNITS)
        .into_iter()
        .filter(|(id, _)| usize::try_from(id.unit).unwrap() + 1 >= takeover)
        .map(|(_, lag)| lag)
        .max()
        .unwrap_or(0);
    if held > start_lag {
        problems.push(format!(
            "{context}: a unit is held for {held} packets, a stream's start holds {start_lag}"
        ));
    }
    problems
}

/// A change of source starts a timeline of its own: what the old source holds
/// comes out first, and the new source is presented at its own times and held
/// back no longer than a stream that begins, whichever way its clock moved.
#[test]
fn a_change_of_source_starts_a_new_timeline() {
    let mut problems = Vec::new();
    for kind in KINDS {
        let video = kind != RtpMediaKind::Aac;
        for (old_reordered, new_reordered) in
            [(false, false), (true, true), (true, false), (false, true)]
        {
            for new_spacing in [1, 2] {
                if !video && (old_reordered || new_reordered) {
                    continue;
                }
                let sending = Sending {
                    old_reordered,
                    new_reordered,
                    new_spacing,
                };
                for change in &CHANGES {
                    problems.extend(change_problems(kind, sending, change));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A second source on the clock of the first, each source reporting that clock
/// to the wallclock, beside a track that never changes: the two tracks stay as
/// far apart as they would have been had the first never changed source.
#[test]
fn a_change_to_a_source_on_the_same_clock_keeps_the_tracks_aligned() {
    const OTHER: TrackId = TrackId::new(2);
    const FIRST_UNITS: u32 = 5;
    const UNITS: u32 = 10;
    let kind = RtpMediaKind::Aac;
    let clock = broadcast_core::timescale!(48_000);
    let frame = u64::from(step(kind));
    let aligned = |base: u64, change: bool| {
        let mut depacketiser = RtpStreamDepacketiser::new(
            [TRACK, OTHER]
                .map(|id| RtpStreamTrack::new(id, kind, config(kind), clock))
                .into(),
            test_harness::collect::rtp_limits().with_source(limits()),
        );
        let feed = |depacketiser: &mut RtpStreamDepacketiser, id: TrackId, wire: Vec<Wire>| {
            for event in wire {
                let Wire::Rtp(packet) = event else { continue };
                depacketiser.push(id, &packet.bytes).unwrap();
            }
        };
        let stamp = |n: u64| u32::try_from((base + n * frame) % WRAP).unwrap();
        let (first, second) = if change { (1, 2) } else { (1, 1) };
        feed(
            &mut depacketiser,
            OTHER,
            stamped_run(kind, 1, 0, UNITS, base, false, 1),
        );
        feed(
            &mut depacketiser,
            TRACK,
            stamped_run(kind, first, 0, FIRST_UNITS, base, false, 1),
        );
        assert!(depacketiser.push_rtcp(TRACK, &sender_report(first, 100, stamp(0))));
        assert!(depacketiser.push_rtcp(OTHER, &sender_report(1, 100, stamp(0))));
        feed(
            &mut depacketiser,
            TRACK,
            stamped_run(
                kind,
                second,
                FIRST_UNITS,
                UNITS - FIRST_UNITS,
                base + u64::from(FIRST_UNITS) * frame,
                false,
                1,
            ),
        );
        assert!(depacketiser.push_rtcp(
            TRACK,
            &sender_report(second, 101, u32::try_from((base + 48_000) % WRAP).unwrap())
        ));
        depacketiser.sync_start_decode_times()
    };
    for base in [1_000_000, WRAP - 3 * frame, WRAP - 20 * frame] {
        assert_eq!(
            aligned(base, true),
            aligned(base, false),
            "clock starting at {base}"
        );
    }
}

/// A source that restarts its sequence numbers is a new run of the same
/// timeline's source: the report that tied the old run's clock to the wallclock
/// does not tie the new one's.
#[test]
fn a_sequence_restart_does_not_keep_the_report_of_the_old_run() {
    const OTHER: TrackId = TrackId::new(2);
    let kind = RtpMediaKind::Aac;
    let clock = broadcast_core::timescale!(48_000);
    let mut depacketiser = RtpStreamDepacketiser::new(
        [TRACK, OTHER]
            .map(|id| RtpStreamTrack::new(id, kind, config(kind), clock))
            .into(),
        test_harness::collect::rtp_limits().with_source(limits()),
    );
    let feed = |depacketiser: &mut RtpStreamDepacketiser, id: TrackId, wire: Vec<Wire>| {
        for event in wire {
            let Wire::Rtp(packet) = event else { continue };
            depacketiser.push(id, &packet.bytes).unwrap();
        }
    };
    feed(&mut depacketiser, OTHER, run_of(kind, 1, 0..5, 1));
    feed(&mut depacketiser, TRACK, run_of(kind, 1, 0..5, 1));
    assert!(depacketiser.push_rtcp(TRACK, &sender_report(1, 100, 1_000_000)));
    assert!(depacketiser.push_rtcp(OTHER, &sender_report(1, 100, 1_000_000)));
    assert_eq!(depacketiser.sync_start_decode_times().len(), 2);
    let restarted: Vec<Wire> = (0..5).flat_map(|n| unit(kind, 1, 30_000, n, 1)).collect();
    feed(&mut depacketiser, TRACK, restarted);
    assert!(
        depacketiser.sync_start_decode_times().is_empty(),
        "the old run's report still ties the track to the wallclock"
    );
}

/// Packets of `ssrc` that start no unit: the second slice of each of two-slice
/// units, so nothing a source gives before it is replaced is a whole unit.
fn headless_run(kind: RtpMediaKind, ssrc: u32, count: u32, stamp: u32) -> Vec<Wire> {
    let first_seq = u16::try_from(ssrc * 13_001 % 65_536).unwrap();
    (0..count)
        .filter_map(|n| unit(kind, ssrc, first_seq, n, 2).pop())
        .map(|wire| match wire {
            Wire::Rtp(mut packet) => {
                packet.bytes[4..8].copy_from_slice(&stamp.to_be_bytes());
                Wire::Rtp(packet)
            }
            other => other,
        })
        .collect()
}

/// A source that is replaced before it has given a unit leaves the clock of the
/// one before it to the next: the third source, on the first one's clock, goes
/// on from it without a step, a wrap included, whether it is a new source or
/// the first one come back.
#[test]
fn a_source_that_gave_no_unit_does_not_lose_the_clock_before_it() {
    for kind in [RtpMediaKind::H264, RtpMediaKind::H265] {
        for comes_back in [false, true] {
            let old_start = WRAP - 50_000;
            let old = stamped_run(kind, 1, 0, OLD_UNITS, old_start, false, 1);
            let old_stamps = stamps_of(kind, old_start, OLD_UNITS, false, 1);
            let old_last = unwrapped_by_rule(&old_stamps, None).pop();
            let third = if comes_back { 1 } else { 3 };
            let base = (old_start + u64::from(OLD_UNITS + 3) * u64::from(step(kind))) % WRAP;
            let mut wire = old;
            wire.extend(headless_run(kind, 2, 12, 777));
            wire.extend(stamped_run(
                kind, third, OLD_UNITS, NEW_UNITS, base, false, 1,
            ));
            let (seen, _) = trace(kind, &wire);
            let after: Vec<&Seen> = seen.iter().filter(|s| s.id.unit >= OLD_UNITS).collect();
            let placed = unwrapped_by_rule(&stamps_of(kind, base, NEW_UNITS, false, 1), old_last);
            assert!(
                !after.is_empty(),
                "{kind:?}: nothing came out of the third source"
            );
            assert!(
                seen.iter().all(|s| s.id.ssrc != 2),
                "{kind:?}: the second source gave a unit"
            );
            for s in &after {
                let index = usize::try_from(s.id.unit - OLD_UNITS).unwrap();
                assert_eq!(
                    i128::from(s.pts),
                    placed[index],
                    "{kind:?} comes back {comes_back}: {:?}",
                    s.id
                );
            }
        }
    }
}
