//! Regression replay of the minimized st2022_seamless fuzz third fuzz crash 52a3
//! Checks are the fuzz target's: emitted once, in order, every gap reported.

use std::collections::BTreeSet;
use std::time::Duration;

use broadcast_core::damage::DamageKind;
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const HEADER: usize = 12;
const START: u64 = 4 * 65_536;
const INPUT: &[u8] = &[35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 17, 17, 0, 0, 8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220, 42, 112, 112, 17, 17, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0];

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
        u32::from_be_bytes(d[HEADER..HEADER + 4].try_into().unwrap()),
        u64::from_be_bytes(d[HEADER + 4..HEADER + 12].try_into().unwrap()),
    )
}

#[derive(Default)]
struct Truth {
    first_seqs: Vec<u16>,
    last: Option<(u32, u64)>,
    emitted: BTreeSet<(u32, u64)>,
    runs: Vec<(u16, u64)>,
    next_ordinal: Option<u64>,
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
            MergeOutput::Packet(packet) => {
                let (stream, index) = identity(packet.datagram());
                eprintln!("OUT index={index}");
                assert!(
                    self.emitted.insert((stream, index)),
                    "datagram {index} of stream {stream} emitted twice"
                );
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
                assert_eq!(packet.seq().get(), self.seq(stream, index));
                if let Some(n) = self.next_ordinal {
                    assert_eq!(packet.ordinal(), n, "ordinal out of step");
                }
                self.next_ordinal = Some(packet.ordinal() + 1);
            }
            MergeOutput::Lost(loss) => {
                if let Some(n) = self.next_ordinal {
                    assert_eq!(loss.ordinal(), n, "loss ordinal out of step");
                }
                self.next_ordinal = Some(loss.ordinal() + loss.count());
                self.runs.push((loss.first().get(), loss.count()));
            }
            MergeOutput::Damage(damage) if damage.kind() == DamageKind::Resynchronised => {
                self.check_runs(None);
                self.runs.clear();
                self.last = None;
                self.next_ordinal = None;
            }
            _ => {}
        }
    }
}

#[test]
fn the_third_fuzz_crash_accounts_for_every_index() {
    let data = INPUT;
    let paths = (data[0] % 4) as usize + 1;
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Sbr)
        .with_max_held(1usize << (data[1] % 18))
        .with_max_skew(Duration::from_micros(u64::from(data[2]) * 50 + 1))
        .with_max_gap(Duration::from_micros(u64::from(data[3]) * 50));
    let tick = if data[3] & 1 == 0 { 1_000 } else { 100_000 };
    let mut merger = SeamlessMerger::new(paths, bounds).unwrap();
    let mut truth = Truth {
        first_seqs: vec![u16::from_be_bytes([data[2], data[1]])],
        ..Truth::default()
    };
    let mut cursors: Vec<Path> = (0..paths)
        .map(|path| {
            let place = data[4 + path];
            Path {
                stream: 0,
                cursor: START - u64::from(place >> 6) * 65_536 - u64::from(place & 0x3F),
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
    for record in data[8..].chunks(4) {
        let [op, first, second, third] = [0, 1, 2, 3].map(|i| record.get(i).copied().unwrap_or(0));
        now += u64::from(first) * tick;
        let at = Instant::from_nanos(now);
        let path_index = usize::from(op >> 4) % paths;
        let path = &mut cursors[path_index];
        let mut after_run = None;
        let sent = match op & 0x0F {
            0..=5 => {
                path.cursor += 1;
                Some(path.cursor)
            }
            6 | 7 => {
                let run = if op & 0x0F == 6 {
                    u64::from(second)
                } else {
                    u64::from(u16::from_be_bytes([second, third]) & 0x7FFF)
                };
                path.cursor += 2 + run;
                after_run = Some(path.cursor - 1);
                Some(path.cursor)
            }
            8 | 9 => path.cursor.checked_sub(u64::from(second % 64)),
            10 => {
                if path.stream as usize + 1 == truth.first_seqs.len() {
                    truth.first_seqs.push(u16::from_be_bytes([second, third]));
                }
                path.stream += 1;
                path.cursor = u64::from(second);
                Some(path.cursor)
            }
            11 | 12 => {
                merger.on_deadline(at).unwrap();
                None
            }
            13 => {
                merger
                    .feed((PathId::new(path_index), vec![first, second, third]), at)
                    .unwrap();
                None
            }
            _ => {
                let due = merger.next_deadline().filter(|due| *due <= at);
                merger.on_deadline(due.unwrap_or(at)).unwrap();
                None
            }
        };
        for index in after_run.into_iter().chain(sent) {
            let first_seq = truth.first_seqs[path.stream as usize];
            let packet = datagram(path.stream, first_seq, index);
            merger.feed((PathId::new(path_index), packet), at).unwrap();
        }
        drain(&mut merger, &mut truth);
    }
    merger.finish().unwrap();
    drain(&mut merger, &mut truth);
    truth.check_runs(None);
}
