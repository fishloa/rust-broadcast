#![no_main]

use broadcast_core::damage::DamageKind;
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use libfuzzer_sys::fuzz_target;
use rtp_packet::seq::MIN_SEQUENTIAL;
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};
use std::time::Duration;

// The ST 2022-7 merger over fuzzer-chosen arrivals of a source stream whose
// truth the target holds: every datagram carries its stream (one per sender
// restart, each with its own SSRC and first sequence number) and its index
// in that stream, and the sequence number is a function of the two. A path
// is a cursor into the source: it delivers in order, loses runs of up to
// half the sequence space (delivering the two packets after a run, as RFC
// 3550 A.1 validation needs before the merger counts across it), repeats
// and reorders a little, and starts where the fuzzer puts it, whole wraps
// of the sequence space behind the others included (so its stale datagrams
// carry the live sequence numbers). Up to four paths, windows from 1 to
// 2^17 packets, deadlines, garbage datagrams.
//
// Checked against that truth, never against the ordinals the merger
// assigns: between two Resynchronised reports the output is one stream's
// source order (no datagram twice, nothing out of order), and no datagram
// comes out twice within a wrap of the sequence space of output positions
// (each packet emitted or reported lost) and four times max_skew + max_gap
// of arrival time, even across a report: a copy that arrives after its PT is
// not used (ST 2022-7:2019 §7), and beyond either bound its bytes cannot tell
// it from a sender replaying (Annex A). The indices missing between two delivered packets are exactly the
// reported loss runs, each starting at the sequence number the source gave
// that index. The ordinals must agree with it, and the merger never holds
// more than `max_waiting`. Liveness (the module's adoption rule, once
// validated and during an outage): when no datagram of the stream the output
// follows has been fed, and its startup has not ended, for longer than
// `outage_after`, and since then one path has fed `MIN_SEQUENTIAL`
// sequential datagrams of another stream that were never emitted, a
// `Resynchronised` report follows that feed.

use std::collections::BTreeMap;

const HEADER: usize = 12;
const START: u64 = 4 * 65_536;
const WRAP: u64 = 65_536;
const COUNT_LOST_GAPS: u32 = 4;

struct Path {
    stream: u32,
    cursor: u64,
}

fn datagram(stream: u32, first_seq: u16, index: u64) -> Vec<u8> {
    let mut d = vec![0x80, 97];
    d.extend_from_slice(&first_seq.wrapping_add(index as u16).to_be_bytes());
    d.extend_from_slice(&(index as u32).wrapping_mul(48).to_be_bytes());
    d.extend_from_slice(&(stream + 1).to_be_bytes());
    d.extend_from_slice(&stream.to_be_bytes());
    d.extend_from_slice(&index.to_be_bytes());
    d
}

fn identity(d: &[u8]) -> (u32, u64) {
    (
        u32::from_be_bytes(d[HEADER..HEADER + 4].try_into().expect("stream")),
        u64::from_be_bytes(d[HEADER + 4..HEADER + 12].try_into().expect("index")),
    )
}

#[derive(Default)]
struct Truth {
    first_seqs: Vec<u16>,
    last: Option<(u32, u64)>,
    emitted: BTreeMap<(u32, u64), (u64, Instant)>,
    horizon: Duration,
    passed: u64,
    runs: Vec<(u16, u64)>,
    next_ordinal: Option<u64>,
    followed: Option<u32>,
    resyncs: u64,
}

impl Truth {
    fn seq(&self, stream: u32, index: u64) -> u16 {
        self.first_seqs[stream as usize].wrapping_add(index as u16)
    }

    fn check_runs(&self, before: Option<u64>) {
        let Some((stream, after)) = self.last else {
            assert!(self.runs.is_empty(), "a loss before the first packet");
            return;
        };
        let mut at = after + 1;
        for (first, count) in &self.runs {
            assert!(*count > 0, "an empty loss run");
            assert_eq!(*first, self.seq(stream, at), "a loss run starts elsewhere");
            at += count;
        }
        if let Some(before) = before {
            assert_eq!(at, before, "indices neither delivered nor reported lost");
        }
    }

    fn take(&mut self, output: MergeOutput<Vec<u8>>) {
        match output {
            MergeOutput::Packet(p) => {
                let (stream, index) = identity(p.datagram());
                let arrived = p.arrived();
                if let Some((at, first)) =
                    self.emitted.insert((stream, index), (self.passed, arrived))
                {
                    assert!(
                        self.passed - at >= WRAP
                            || arrived.saturating_duration_since(first) > self.horizon,
                        "datagram {index} of stream {stream} emitted twice within a wrap"
                    );
                }
                self.passed += 1;
                if let Some((current, last)) = self.last {
                    assert_eq!(
                        stream, current,
                        "another stream without a resynchronisation"
                    );
                    assert!(index > last, "index {index} after {last}: out of order");
                }
                self.check_runs(Some(index));
                self.runs.clear();
                self.last = Some((stream, index));
                self.followed = Some(stream);
                assert_eq!(p.seq().get(), self.seq(stream, index));
                if let Some(n) = self.next_ordinal {
                    assert_eq!(p.ordinal(), n, "ordinal out of step");
                }
                self.next_ordinal = Some(p.ordinal() + 1);
            }
            MergeOutput::Lost(l) => {
                if let Some(n) = self.next_ordinal {
                    assert_eq!(l.ordinal(), n, "loss ordinal out of step");
                }
                self.next_ordinal = Some(l.ordinal() + l.count());
                self.passed += l.count();
                self.runs.push((l.first().get(), l.count()));
            }
            MergeOutput::Damage(d) if d.kind() == DamageKind::Resynchronised => {
                self.check_runs(None);
                self.runs.clear();
                self.last = None;
                self.next_ordinal = None;
                self.followed = None;
                self.resyncs += 1;
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Liveness {
    fed: u64,
    epoch: (u64, Option<u32>),
    previous: Option<Instant>,
    started: Option<Instant>,
    last_fed: BTreeMap<u32, (Instant, u64)>,
    runs: Vec<Option<(u32, u64, usize, u64)>>,
}

impl Liveness {
    fn owed(
        &mut self,
        truth: &Truth,
        path: usize,
        (stream, index): (u32, u64),
        at: Instant,
        outage_after: Duration,
    ) -> bool {
        self.fed += 1;
        if self.epoch != (truth.resyncs, truth.followed) {
            self.epoch = (truth.resyncs, truth.followed);
            self.runs.fill(None);
            self.started = self.previous;
        }
        self.previous = Some(at);
        let run = &mut self.runs[path];
        *run = if truth.emitted.contains_key(&(stream, index)) {
            None
        } else {
            match *run {
                Some((s, last, count, first)) if s == stream && last + 1 == index => {
                    Some((stream, index, count + 1, first))
                }
                _ => Some((stream, index, 1, self.fed)),
            }
        };
        let owed = truth.followed.is_some_and(|followed| {
            let Some(&(last_at, last_fed)) = self.last_fed.get(&followed) else {
                return false;
            };
            followed != stream
                && run.is_some_and(|(_, _, count, first)| {
                    count >= usize::from(MIN_SEQUENTIAL) && first > last_fed
                })
                && at.saturating_duration_since(last_at.max(self.started.unwrap_or(last_at)))
                    > outage_after
        });
        self.last_fed.insert(stream, (at, self.fed));
        owed
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }
    let paths = (data[0] % 4) as usize + 1;
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Sbr)
        .with_max_held(1usize << (data[1] % 18))
        .with_max_skew(Duration::from_micros(u64::from(data[2]) * 50 + 1))
        .with_max_gap(Duration::from_micros(u64::from(data[3]) * 50));
    let tick = if data[3] & 1 == 0 { 1_000 } else { 100_000 };
    let mut merger = SeamlessMerger::new(paths, bounds).expect("bounds are valid");
    let mut truth = Truth {
        first_seqs: vec![u16::from_be_bytes([data[2], data[1]])],
        horizon: (bounds.max_skew + bounds.max_gap) * COUNT_LOST_GAPS,
        ..Truth::default()
    };
    let mut liveness = Liveness {
        runs: vec![None; paths],
        ..Liveness::default()
    };
    // Each path starts up to three wraps of the sequence space behind, to
    // within a few packets.
    let mut cursors: Vec<Path> = (0..paths)
        .map(|p| {
            let place = data[4 + p];
            let wraps = u64::from(place >> 6);
            let near = u64::from(place & 0x3F);
            Path {
                stream: 0,
                cursor: START - wraps * 65_536 - near,
            }
        })
        .collect();
    let mut now = 0u64;
    let drain = |merger: &mut SeamlessMerger<Vec<u8>>, truth: &mut Truth| {
        while let Some(output) = merger.poll() {
            truth.take(output);
        }
        assert!(merger.held() <= bounds.max_waiting(paths));
    };
    for rec in data[8..].chunks(4) {
        let [op, a, b, c] = [0, 1, 2, 3].map(|i| rec.get(i).copied().unwrap_or(0));
        now += u64::from(a) * tick;
        let at = Instant::from_nanos(now);
        let p = usize::from(op >> 4) % paths;
        let path = &mut cursors[p];
        let mut after_run = None;
        let sent = match op & 0x0F {
            // The next packet.
            0..=5 => {
                path.cursor += 1;
                Some(path.cursor)
            }
            // A run is lost; the two packets after it arrive.
            6 | 7 => {
                let run = if op & 0x0F == 6 {
                    u64::from(b)
                } else {
                    u64::from(u16::from_be_bytes([b, c]) & 0x7FFF)
                };
                path.cursor += 2 + run;
                after_run = Some(path.cursor - 1);
                Some(path.cursor)
            }
            // A repeat or a late packet of this path.
            8 | 9 => path.cursor.checked_sub(u64::from(b % 64)),
            // The sender restarts: a new stream, which this path follows.
            10 => {
                if path.stream as usize + 1 == truth.first_seqs.len() {
                    truth.first_seqs.push(u16::from_be_bytes([b, c]));
                }
                path.stream += 1;
                path.cursor = u64::from(b);
                Some(path.cursor)
            }
            11 | 12 => {
                merger.on_deadline(at).expect("deadline");
                None
            }
            13 => {
                merger
                    .feed((PathId::new(p), vec![a, b, c]), at)
                    .expect("path in range");
                None
            }
            _ => {
                let due = merger.next_deadline().filter(|due| *due <= at);
                merger.on_deadline(due.unwrap_or(at)).expect("deadline");
                None
            }
        };
        let resyncs = truth.resyncs;
        let mut owed = false;
        for index in after_run.into_iter().chain(sent) {
            let first_seq = truth.first_seqs[path.stream as usize];
            let d = datagram(path.stream, first_seq, index);
            owed |= liveness.owed(&truth, p, (path.stream, index), at, merger.outage_after());
            merger.feed((PathId::new(p), d), at).expect("path in range");
        }
        drain(&mut merger, &mut truth);
        assert!(
            !owed || truth.resyncs > resyncs,
            "a validated stream was not adopted during an outage"
        );
    }
    merger.finish().expect("finish");
    drain(&mut merger, &mut truth);
    truth.check_runs(None);
});
