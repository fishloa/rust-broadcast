//! The PES unit-size cap and the accumulator's read-back accessors (audit 21,
//! #2924). A unit of exactly the cap is a real unit (a PES packet that lands
//! exactly on the configured bound must not vanish), and one byte past it is
//! what the cap exists to drop.

use mpeg_pes::PesAssembler;

use crate::support::cc;

/// An unbounded PES header (`PES_packet_length = 0`) followed by `len` bytes:
/// an open-ended unit that runs until the next PUSI or flush.
fn unbounded(len: usize, byte: u8) -> Vec<u8> {
    let mut out = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00];
    out.extend(std::iter::repeat_n(byte, len));
    out
}

fn unit(len: usize, byte: u8) -> Vec<u8> {
    vec![byte; len]
}

fn pop_all(a: &mut PesAssembler) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| a.pop()).collect()
}

#[test]
fn a_unit_of_exactly_the_cap_is_kept() {
    let mut accumulator = PesAssembler::new(12);
    assert_eq!(accumulator.max_unit_size(), 12);
    assert!(!accumulator.is_started());
    assert!(accumulator.is_empty());
    assert_eq!(accumulator.len(), 0);
    accumulator.feed(true, &unbounded(3, 7), cc(0));
    assert!(accumulator.is_started());
    assert!(!accumulator.is_empty());
    assert_eq!(accumulator.len(), 12);
    assert_eq!(accumulator.flush(), Some(unbounded(3, 7)));
    assert!(!accumulator.is_started());
    assert_eq!(accumulator.len(), 0);
}

#[test]
fn a_pusi_payload_one_past_the_cap_is_dropped_and_reported() {
    let mut accumulator = PesAssembler::new(10);
    accumulator.feed(true, &unbounded(2, 7), cc(0));
    assert!(!accumulator.is_started());
    assert!(accumulator.is_empty());
    assert_eq!(accumulator.len(), 0);
    assert_eq!(accumulator.take_damage().len(), 1);
    accumulator.feed(false, &unit(1, 7), cc(1));
    assert!(pop_all(&mut accumulator).is_empty());
    assert_eq!(accumulator.flush(), None);
}

#[test]
fn the_next_pusi_hands_back_the_completed_capped_unit() {
    let mut accumulator = PesAssembler::new(16);
    accumulator.feed(true, &unbounded(4, 3), cc(0));
    assert!(pop_all(&mut accumulator).is_empty());
    accumulator.feed(true, b"next", cc(1));
    assert_eq!(pop_all(&mut accumulator), vec![unbounded(4, 3)]);
    assert_eq!(accumulator.len(), 4);
    assert!(accumulator.is_started());
    // `b"next"` is four bytes: not even the fixed PES header (`packet_start_code_prefix`
    // + stream_id + PES_packet_length), so at end of stream it is no complete
    // PES: dropped and reported as a short unit with the bytes it held.
    assert_eq!(accumulator.flush(), None);
    let damage = accumulator.take_damage();
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].what(), "PES packet: short unit");
    assert_eq!(damage[0].location().count(), Some(4));
}

#[test]
fn a_continuation_that_would_pass_the_cap_drops_the_unit() {
    let mut accumulator = PesAssembler::new(12);
    accumulator.feed(true, &unbounded(0, 1), cc(0));
    accumulator.feed(false, &unit(3, 2), cc(1));
    assert_eq!(accumulator.len(), 12);
    accumulator.feed(false, &unit(1, 3), cc(2));
    assert!(!accumulator.is_started());
    assert_eq!(accumulator.len(), 0);
    assert_eq!(accumulator.take_damage().len(), 1);
    assert_eq!(accumulator.flush(), None);
}

#[test]
fn the_cap_is_the_callers_and_nothing_supplies_one() {
    let mut assembler = PesAssembler::new(8);
    assert_eq!(assembler.max_unit_size(), 8);
    assembler.feed(true, &unbounded(0, 1), cc(0));
    assert!(!assembler.is_started());
    let source = include_str!("../../src/assembler.rs");
    for banned in ["impl Default", "derive(Default", "DEFAULT_MAX"] {
        assert!(
            !source
                .split("#[cfg(test)]")
                .next()
                .unwrap_or("")
                .contains(banned),
            "src/assembler.rs mentions {banned}"
        );
    }
}
