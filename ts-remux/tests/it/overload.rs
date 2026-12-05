//! The three overload policies, on real input fed faster than the output drains.

use broadcast_core::damage::DamageKind;
use broadcast_core::stage::{Demand, Instant, Stage};
use test_fixtures as fx;
use ts_remux::{Error, Event, Fed, InputConfig, InputId, Out, Overflow, Remux, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const QUEUE: usize = 1024;

fn small_queue_config() -> ts_remux::RemuxConfig {
    let mut cfg = config(CBR);
    cfg.limits.max_queued_packets_per_input = nz(QUEUE);
    cfg.limits.pre_resolve_packets = QUEUE;
    cfg
}

fn feed_all_without_polling(r: &mut Remux, bytes: &[u8]) -> Vec<Error> {
    let mut errors = Vec::new();
    for chunk in bytes.chunks(188 * 16) {
        if let Err(e) = r.feed(
            Fed {
                input: InputId::new(0),
                bytes: chunk,
            },
            Instant::ZERO,
        ) {
            errors.push(e);
        }
    }
    errors
}

#[test]
fn backpressure_refuses_the_batch_and_loses_nothing() {
    let bytes = fx::read("ts/france2.ts");
    let mut r = Remux::new(small_queue_config()).expect("remux");
    r.add_input(
        InputId::new(0),
        InputConfig::new(Selection::All, Overflow::Backpressure),
    )
    .expect("input");
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    let mut refused = 0;
    let mut pos = 0;
    while pos < bytes.len() {
        let end = (pos + 188 * 16).min(bytes.len());
        match r.feed(
            Fed {
                input: InputId::new(0),
                bytes: &bytes[pos..end],
            },
            Instant::ZERO,
        ) {
            Ok(()) => pos = end,
            Err(Error::QueueFull(_)) => {
                refused += 1;
                assert!(matches!(r.demand(), Demand::Next { hint } if hint < 188 * 16));
                drain(&mut r, &mut run);
            }
            Err(e) => panic!("{e}"),
        }
        assert!(r.queued(InputId::new(0)).expect("input") <= QUEUE);
        if refused > 100_000 {
            panic!("the stage never drained");
        }
    }
    r.finish_input(InputId::new(0));
    r.finish().expect("finish");
    drain(&mut r, &mut run);
    assert!(refused > 0, "the queue bound was reached");
    assert!(
        run.damage
            .iter()
            .all(|d| d.kind() != DamageKind::MediaUnitDropped)
    );
    assert_es_identity(&bytes, &run, InputId::new(0));
}

#[test]
fn a_batch_larger_than_the_whole_queue_can_never_be_accepted() {
    let bytes = fx::read("ts/france2.ts");
    let mut r = Remux::new(small_queue_config()).expect("remux");
    r.add_input(
        InputId::new(0),
        InputConfig::new(Selection::All, Overflow::Backpressure),
    )
    .expect("input");
    let err = r.feed(
        Fed {
            input: InputId::new(0),
            bytes: &bytes[..188 * (QUEUE + 1)],
        },
        Instant::ZERO,
    );
    assert_eq!(
        err,
        Err(Error::BatchExceedsQueue(InputId::new(0), QUEUE + 1))
    );
}

#[test]
fn drop_newest_reports_every_drop_and_keeps_every_pcr_packet() {
    let bytes = fx::read("ts/france2.ts");
    let mut r = Remux::new(small_queue_config()).expect("remux");
    r.add_input(
        InputId::new(0),
        InputConfig::new(Selection::All, Overflow::DropNewest),
    )
    .expect("input");
    let errors = feed_all_without_polling(&mut r, &bytes);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(r.queued(InputId::new(0)).expect("input") <= QUEUE);
    r.finish_input(InputId::new(0));
    r.finish().expect("finish");
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    drain(&mut r, &mut run);
    let dropped: u64 = run
        .damage
        .iter()
        .filter(|d| d.kind() == DamageKind::MediaUnitDropped)
        .map(|d| d.location().ordinal().expect("drop count"))
        .sum();
    assert!(dropped > 0);
    let kept = packets(&run.bytes)
        .filter(|p| u16::from_be_bytes([p[1] & 0x1F, p[2]]) > 0x1F)
        .count() as u64;
    let offered = packets(&bytes)
        .filter(|p| u16::from_be_bytes([p[1] & 0x1F, p[2]]) > 0x1F)
        .count() as u64;
    assert!(
        kept + dropped >= offered - 64,
        "kept {kept} dropped {dropped} offered {offered}"
    );
    let first_pmt = packets(&bytes)
        .position(|p| u16::from_be_bytes([p[1] & 0x1F, p[2]]) == 0x6E)
        .expect("the PMT is in the capture");
    let after_resolution = pcrs(&bytes)
        .iter()
        .filter(|p| p.0 > first_pmt + QUEUE)
        .count();
    let output_pcrs = pcrs(&run.bytes).len();
    assert!(
        output_pcrs >= after_resolution,
        "PCR packets are evicted last: {output_pcrs} of {after_resolution}"
    );
}

#[test]
fn disconnect_removes_the_input_and_its_programmes_leave() {
    let bytes = fx::read("ts/france2.ts");
    let mut r = Remux::new(small_queue_config()).expect("remux");
    r.add_input(
        InputId::new(0),
        InputConfig::new(Selection::All, Overflow::DisconnectInput),
    )
    .expect("input");
    feed_all_without_polling(&mut r, &bytes);
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    while let Some(out) = r.poll() {
        match out {
            Out::Event(e) => run.events.push(e),
            Out::Damage(d) => run.damage.push(d),
            _ => {}
        }
    }
    assert!(
        run.events.contains(&Event::InputDisconnected {
            input: InputId::new(0)
        }),
        "{:?}",
        run.events
    );
    assert!(
        run.events
            .iter()
            .any(|e| matches!(e, Event::ProgrammeRemoved { .. }))
    );
    assert!(
        run.damage
            .iter()
            .any(|d| d.kind() == DamageKind::TrackDropped)
    );
    assert_eq!(
        r.feed(
            Fed {
                input: InputId::new(0),
                bytes: &bytes[..188]
            },
            Instant::ZERO
        ),
        Err(Error::UnknownInput(InputId::new(0)))
    );
}
