//! Live pacing: slot `k` is released when the caller's clock reaches the slot's time.

use broadcast_core::stage::{Instant, Stage};
use test_fixtures as fx;
use ts_remux::{Fed, InputId, Out, Pacing, Remux, Selection};

use crate::support::*;

const BITRATE: u64 = 20_000_000;

fn slots_due_by(elapsed_micros: u64) -> u64 {
    let mut n = 0u64;
    while ((u128::from(n) * 1504 * 27_000_000 / u128::from(BITRATE)) as u64) / 27 <= elapsed_micros
    {
        n += 1;
    }
    n
}

#[test]
fn live_output_follows_the_callers_clock_slot_for_slot() {
    let bytes = fx::read("ts/france2.ts");
    let mut cfg = config(BITRATE);
    cfg.pacing = Pacing::Live;
    let mut r = Remux::new(cfg).expect("remux");
    r.add_input(InputId::new(0), input(Selection::All))
        .expect("input");
    let start = 5_000;
    let mut produced = 0u64;
    let mut fed = 0;
    let mut base = None;
    while fed + 188 * 7 <= bytes.len() && base.is_none() {
        r.feed(
            Fed {
                input: InputId::new(0),
                bytes: &bytes[fed..fed + 188 * 7],
            },
            Instant::from_micros(start),
        )
        .expect("feed");
        fed += 188 * 7;
        while let Some(out) = r.poll() {
            if let Out::Event(ts_remux::Event::Started) = out {
                base = Some(start);
            }
            if let Out::Packets { bytes, .. } = out {
                produced += (bytes.len() / 188) as u64;
            }
        }
    }
    let base = base.expect("the output started");
    for step in 1..=20u64 {
        let now = base + step * 10_000;
        if r.queued(InputId::new(0)).expect("input") < 100 && fed + 188 * 64 <= bytes.len() {
            r.feed(
                Fed {
                    input: InputId::new(0),
                    bytes: &bytes[fed..fed + 188 * 64],
                },
                Instant::from_micros(now),
            )
            .expect("feed");
            fed += 188 * 64;
        }
        r.on_deadline(Instant::from_micros(now)).expect("deadline");
        while let Some(out) = r.poll() {
            if let Out::Packets { bytes, .. } = out {
                produced += (bytes.len() / 188) as u64;
            }
        }
        assert_eq!(produced, slots_due_by(now - base), "at {step} x 10 ms");
    }
    assert!(r.next_deadline().expect("live has a deadline").as_micros() > base + 200_000);
}
