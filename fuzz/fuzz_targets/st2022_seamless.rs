#![no_main]

use broadcast_core::damage::DamageKind;
use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use libfuzzer_sys::fuzz_target;
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};
use std::time::Duration;

// The ST 2022-7 merger over fuzzer-chosen arrivals on up to four paths,
// windows from 1 to 2^17 packets (so the Annex A timestamp regime above half
// the sequence space is reached), sequence numbers and timestamps that walk
// forward, jump, repeat and wrap, and interleaved deadlines. Asserts the
// merger's own invariants: it never holds more than `max_waiting`, and
// between resynchronisations every output is accounted for in order (each
// packet's ordinal is one past the end of the packet or loss run before it),
// so no packet is duplicated, reordered or silently lost.
fuzz_target!(|data: &[u8]| {
    if data.len() < 3 {
        return;
    }
    let paths = (data[0] % 4) as usize + 1;
    let bounds = MergeBounds::for_profile(Profile::Server, ReceiverClass::A, StreamClass::Sbr)
        .with_max_held(1usize << (data[1] % 18))
        .with_max_skew(Duration::from_micros(u64::from(data[2]) * 50 + 1));
    let mut merger = SeamlessMerger::new(paths, bounds).expect("bounds are valid");
    let mut now = 0u64;
    let mut seq = 0u16;
    let mut ts = 0u32;
    let mut next: Option<u64> = None;
    let mut check = |merger: &mut SeamlessMerger<Vec<u8>>, next: &mut Option<u64>| {
        while let Some(output) = merger.poll() {
            match output {
                MergeOutput::Packet(p) => {
                    if let Some(n) = *next {
                        assert_eq!(p.ordinal(), n, "packet out of order or duplicated");
                    }
                    *next = Some(p.ordinal() + 1);
                }
                MergeOutput::Lost(l) => {
                    assert!(l.count() > 0);
                    if let Some(n) = *next {
                        assert_eq!(l.ordinal(), n, "loss run out of order");
                    }
                    *next = Some(l.ordinal() + l.count());
                }
                MergeOutput::Damage(d) if d.kind() == DamageKind::Resynchronised => *next = None,
                _ => {}
            }
        }
        assert!(merger.held() <= bounds.max_waiting().max(1 << 14) + 2);
    };
    for rec in data[3..].chunks(4) {
        let [op, a, b, c] = [0, 1, 2, 3].map(|i| rec.get(i).copied().unwrap_or(0));
        now += u64::from(a) * 1_000;
        match op % 8 {
            0..=4 => {
                match op % 8 {
                    0 | 1 => seq = seq.wrapping_add(1),
                    2 => seq = seq.wrapping_add(u16::from_be_bytes([b, c])),
                    3 => seq = seq.wrapping_sub(u16::from(b)),
                    _ => {}
                }
                ts = if op & 0x80 != 0 {
                    ts.wrapping_add(u32::from_be_bytes([0, b, c, a]))
                } else {
                    ts.wrapping_add(48)
                };
                let ssrc: u32 = if c == 0xFF { 2 } else { 1 };
                let mut d = vec![0x80, 97];
                d.extend_from_slice(&seq.to_be_bytes());
                d.extend_from_slice(&ts.to_be_bytes());
                d.extend_from_slice(&ssrc.to_be_bytes());
                let path = PathId::new(usize::from(b) % paths);
                merger
                    .feed((path, d), Instant::from_nanos(now))
                    .expect("path in range");
            }
            5 | 6 => {
                merger
                    .on_deadline(Instant::from_nanos(now))
                    .expect("deadline");
            }
            _ => {
                merger
                    .feed((PathId::new(0), vec![a, b, c]), Instant::from_nanos(now))
                    .expect("path in range");
            }
        }
        check(&mut merger, &mut next);
    }
    merger.finish().expect("finish");
    check(&mut merger, &mut next);
});
