//! Every crash the `st2022_seamless` fuzz target found, replayed through the
//! target's own scenario: the source stream the generator describes is the
//! truth, never the merger's ordinals. Between two `Resynchronised` reports
//! the output is one stream in source order with every index between two
//! delivered packets reported lost, starting at its source sequence number;
//! no datagram comes out twice within a wrap of output positions even across
//! a report (ST 2022-7:2019 §7 and Annex A); the merger never holds more than
//! `max_waiting`.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::damage::DamageKind;
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const HEADER: usize = 12;
const START: u64 = 4 * 65_536;
const WRAP: u64 = 65_536;

const ARTIFACTS: &[(&str, &[u8])] = &[
    (
        "crash-0372d72f7993853e6c91ff19a8fba3b3142ce566",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 50, 35, 35, 255, 0, 48, 0, 1, 35, 35, 35, 35, 35,
            35, 1, 51, 0, 0, 0, 255, 224, 224, 224, 224, 224, 255, 255, 255, 255, 255, 255, 255, 0,
            255, 255, 0, 0, 119, 1, 1, 0, 0, 10, 138, 112, 0, 17, 69, 154, 255, 255, 224, 224, 224,
            224, 255, 33, 255, 255, 255, 88, 0, 0, 0, 0, 0, 16, 146, 146, 44, 0, 255, 64, 5, 0, 0,
            0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "crash-259865279832033a398ca897802fe07a228df540",
        &[
            5, 1, 2, 0, 0, 0, 0, 0, 0, 0, 8, 0, 1, 0, 0, 10, 138, 112, 0, 0, 0, 219, 219, 219, 25,
            25, 219, 91, 25, 25, 25, 219, 25, 219, 219, 219, 245, 83, 83, 83, 83, 83, 83, 83, 83,
            83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 219, 83, 83, 83, 83, 83, 83, 83, 83, 83,
            83, 83, 83, 83, 83, 83, 219, 10, 112, 83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 83,
            83, 83, 83, 83, 112,
        ],
    ),
    (
        "crash-266b171df5a53e7ebca7c5748d42d8300a5392cd",
        &[
            0, 0, 0, 2, 2, 0, 0, 0, 0, 0, 0, 138, 10, 138, 10, 0, 3, 251, 248, 0, 138, 10, 138, 0,
            0, 0, 0, 0,
        ],
    ),
    (
        "crash-791894be100f3192acbe01faa1661c61d1a94433",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 35, 15, 35, 1, 35, 4, 201, 220, 42, 218, 35, 35, 35,
            35, 112, 112, 112, 112, 3, 0, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 1, 11, 201, 220, 42, 218, 35, 35, 35, 35, 112, 112, 112, 112, 17, 17, 0, 0, 8, 0,
            17, 17, 3, 48, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "crash-c4441c83dffb56996ac98c2e970375f44800ba3a",
        &[
            49, 0, 0, 0, 1, 4, 11, 0, 0, 4, 133, 146, 182, 182, 12, 4, 182, 133, 3,
        ],
    ),
    (
        "minimized-from-0372d72f7993853e6c91ff19a8fba3b3142ce566",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 50, 35, 35, 255, 0, 48, 0, 1, 35, 35, 35, 35, 35,
            35, 1, 51, 0, 0, 0, 255, 224, 224, 224, 224, 224, 255, 255, 255, 255, 255, 255, 255, 0,
            255, 255, 0, 0, 119, 1, 1, 0, 0, 10, 138, 112, 0, 17, 69, 154, 255, 255, 224, 224, 224,
            224, 255, 44, 0, 255, 64, 5, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-0798fb0ea3b82d9c02a797c1d7fb6a2a9d0484f4",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 17, 17, 0, 0,
            8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112,
            112, 17, 17, 0, 0, 8, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-07cc0d9c16c3192ca6647c6eb62ca0d7f79d7e3c",
        &[
            5, 1, 2, 0, 0, 0, 0, 0, 0, 0, 8, 0, 1, 0, 0, 10, 138, 112, 0, 0, 0, 219, 219, 83, 83,
            83, 83, 83, 83, 112,
        ],
    ),
    (
        "minimized-from-120e135b42a3cb5b36056f9540d026293d74bf40",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 17, 17, 0, 0,
            8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112,
            112, 17, 17, 0, 0, 8, 0, 17, 17, 3, 48, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-259865279832033a398ca897802fe07a228df540",
        &[
            5, 1, 2, 0, 0, 0, 0, 0, 0, 0, 8, 0, 1, 0, 0, 10, 138, 112, 0, 0, 0, 219, 219, 83, 83,
            83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 83, 219, 10, 112, 83, 83, 83, 83, 83, 83, 83,
            83, 83, 83, 83, 83, 83, 83, 83, 83, 112,
        ],
    ),
    (
        "minimized-from-266b171df5a53e7ebca7c5748d42d8300a5392cd",
        &[
            0, 0, 0, 2, 2, 0, 0, 0, 0, 0, 0, 138, 10, 138, 10, 0, 3, 251, 248, 0, 138, 10, 138, 0,
            0, 0,
        ],
    ),
    (
        "minimized-from-2c4e91dc29755e8c0e5bc03ebdd535ac431e7d2b",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 17, 17, 0, 0,
            8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220, 42, 112, 112, 17, 17,
            0, 0, 8, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-2f778ee8e2b5fa176e849e2a58d6272b203426e6",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 50, 35, 35, 35, 35, 35, 1, 51, 0, 0, 0, 255, 224,
            224, 224, 224, 224, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 0, 0, 119, 1, 1, 0,
            0, 10, 138, 112, 0, 17, 69, 154, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 64, 5,
            0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-52a33e50437bc2f4a46e562d43ccef8b5ec631ab",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 17, 17, 0, 0,
            8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220, 42, 112, 112, 17, 17,
            0, 0, 0, 0, 0, 8, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-791894be100f3192acbe01faa1661c61d1a94433",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 35, 15, 0, 0, 1, 11, 201, 220, 42, 218, 35, 35, 35,
            35, 112, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 211, 252, 157, 8, 0, 8, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 17, 3,
            48, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-875ce4e2957f73e144b8307d3342b7771c702f08",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 255, 224, 224, 255, 255, 255, 255, 255, 0, 255,
            255, 0, 0, 119, 1, 1, 0, 0, 10, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 64, 5,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-923e58697b106151126948e38b59aeff5e134f5f",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 50, 35, 35, 35, 35, 35, 1, 51, 0, 0, 0, 255, 224,
            224, 224, 224, 224, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 0, 0, 119, 1, 1, 0,
            0, 10, 138, 112, 0, 17, 69, 154, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 64, 5,
            0, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-ab37700d78091da193578172aaa5847735b1e2a9",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 35, 15, 0, 0, 1, 11, 201, 220, 42, 218, 35, 35, 35,
            35, 112, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1,
            11, 201, 220, 42, 218, 35, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 17, 3, 48, 0, 0, 8,
            0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-b0840282d9f5fbc54bab3433f9c65a83722662ca",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 255, 224, 224, 255, 255, 255, 255, 255, 0, 255,
            255, 0, 0, 119, 1, 1, 0, 0, 10, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 64, 5,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-c4441c83dffb56996ac98c2e970375f44800ba3a",
        &[
            49, 0, 0, 0, 1, 4, 11, 0, 0, 4, 133, 146, 182, 182, 12, 4, 182, 133,
        ],
    ),
    (
        "minimized-from-c7baf980218cab1ca217a350ccbf00eca20c2b78",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 0, 0, 11, 255, 255, 255, 255, 255, 0, 255, 255,
            0, 0, 119, 1, 1, 0, 0, 10, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 0, 0, 0, 0,
            0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-c93a4da078b5b223ed8fcf070e848d0ae4319405",
        &[
            0, 0, 0, 2, 2, 0, 0, 0, 0, 0, 0, 138, 10, 138, 10, 0, 3, 251, 248, 0, 138, 10, 138, 0,
            0,
        ],
    ),
    (
        "minimized-from-cadff9fc80460b9184866ae70b61e94692e97fd4",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 0, 50, 35, 35, 35, 35, 35, 1, 51, 0, 0, 0, 255, 224,
            224, 224, 224, 224, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 0, 0, 119, 1, 1, 0,
            0, 10, 255, 255, 224, 224, 224, 224, 255, 44, 0, 255, 64, 5, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-dfb0a233ad0407810e2843eaf8a10f47eba61bd7",
        &[
            37, 35, 1, 35, 35, 15, 0, 0, 0, 0, 51, 0, 0, 0, 255, 224, 224, 224, 224, 224, 255, 255,
            255, 255, 255, 255, 255, 0, 255, 255, 0, 0, 119, 1, 1, 0, 0, 10, 255, 255, 224, 224,
            224, 224, 255, 44, 0, 255, 64, 5, 0, 0, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-f4c19382a2e51c2937819c4d73786e69f8265dfd",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 35, 15, 0, 0, 1, 11, 201, 220, 42, 218, 35, 35, 35,
            35, 112, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 211, 8, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 1, 11, 201, 220, 42, 218, 35, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 17, 3, 48, 0,
            0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-f84d1f2c4f8cf3c3b8b33202ca4c5181c1019c2c",
        &[
            35, 4, 0, 73, 146, 36, 146, 0, 0, 1, 11, 201, 220, 42, 218, 35, 35, 35, 35, 112, 112,
            112, 112, 17, 17, 0, 0, 8, 0, 17, 211, 8, 0, 1, 202, 154, 59, 0, 0, 0, 1, 11, 201, 220,
            42, 218, 35, 112, 112, 112, 17, 17, 0, 0, 8, 0, 17, 17, 3, 48, 0, 0, 8, 0, 0, 0, 0, 0,
        ],
    ),
    (
        "minimized-from-fe6c8f182b4709097b55e2e95ab3d791d5945b8b",
        &[
            5, 1, 2, 0, 0, 0, 8, 0, 1, 0, 0, 10, 138, 112, 0, 0, 0, 219, 219, 83, 83, 83, 83, 83,
            83, 112,
        ],
    ),
];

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
    emitted: BTreeMap<(u32, u64), u64>,
    passed: u64,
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
                if let Some(at) = self.emitted.insert((stream, index), self.passed) {
                    assert!(
                        self.passed - at >= WRAP,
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
                self.passed += loss.count();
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

fn replay(data: &[u8]) {
    if data.len() < 8 {
        return;
    }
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
        let [op, a, b, c] = [0, 1, 2, 3].map(|i| record.get(i).copied().unwrap_or(0));
        now += u64::from(a) * tick;
        let at = Instant::from_nanos(now);
        let p = usize::from(op >> 4) % paths;
        let path = &mut cursors[p];
        let mut after_run = None;
        let sent = match op & 0x0F {
            0..=5 => {
                path.cursor += 1;
                Some(path.cursor)
            }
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
            8 | 9 => path.cursor.checked_sub(u64::from(b % 64)),
            10 => {
                if path.stream as usize + 1 == truth.first_seqs.len() {
                    truth.first_seqs.push(u16::from_be_bytes([b, c]));
                }
                path.stream += 1;
                path.cursor = u64::from(b);
                Some(path.cursor)
            }
            11 | 12 => {
                merger.on_deadline(at).unwrap();
                None
            }
            13 => {
                merger.feed((PathId::new(p), vec![a, b, c]), at).unwrap();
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
            let d = datagram(path.stream, first_seq, index);
            merger.feed((PathId::new(p), d), at).unwrap();
        }
        drain(&mut merger, &mut truth);
    }
    merger.finish().unwrap();
    drain(&mut merger, &mut truth);
    truth.check_runs(None);
}

#[test]
fn every_fuzz_crash_replays_clean() {
    let failed: Vec<&str> = ARTIFACTS
        .iter()
        .filter(|(_, input)| std::panic::catch_unwind(|| replay(input)).is_err())
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(failed, Vec::<&str>::new(), "fuzz crashes that still fail");
}
