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
            let (stap, nal): (&[u8], fn(usize) -> Vec<u8>) = match kind {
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
