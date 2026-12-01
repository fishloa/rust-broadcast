//! `Modulus`'s circular comparison at the sequence-number widths (audit 21,
//! #2922). A `lt` that admits equality inverts duplicate/retransmission
//! detection, and the half-space tie rule is what keeps the ordering
//! antisymmetric.

use broadcast_common::modular::Modulus;

fn space16() -> Modulus {
    Modulus::new::<16>()
}

fn space31() -> Modulus {
    Modulus::new::<31>()
}

fn diff(space: Modulus, a: u64, b: u64) -> i64 {
    space.signed(b, a)
}

#[test]
fn a_sequence_neither_precedes_nor_follows_itself() {
    for space in [space16(), space31()] {
        assert!(!space.lt(5, 5));
        assert!(space.leq(5, 5));
        assert!(!space.gt(5, 5));
        assert!(space.geq(5, 5));
        assert!(!space.is_tie(5, 5));
        assert_eq!(diff(space, 5, 5), 0);
    }
}

#[test]
fn exactly_half_the_space_apart_is_no_ordering_in_either_direction() {
    for space in [space16(), space31()] {
        let half = space.modulus() / 2;
        for (a, b) in [(half, 0u64), (0, half), (half + 1, 1), (1, half + 1)] {
            assert!(space.is_tie(a, b), "bits {}: {a}/{b}", space.bits());
            assert!(!space.lt(a, b), "bits {}: {a}/{b}", space.bits());
            assert!(!space.leq(a, b), "bits {}: {a}/{b}", space.bits());
            assert!(!space.gt(a, b), "bits {}: {a}/{b}", space.bits());
            assert!(!space.geq(a, b), "bits {}: {a}/{b}", space.bits());
        }
        assert_eq!(diff(space, half, 0), half as i64);
        assert_eq!(diff(space, 0, half), half as i64);
    }
}

#[test]
fn the_short_way_round_the_wrap_decides_before_and_after() {
    let s16 = space16();
    assert!(s16.lt(0xFFFF, 0));
    assert!(s16.gt(0, 0xFFFF));
    assert!(!s16.lt(0, 0xFFFF));
    assert!(!s16.gt(0xFFFF, 0));
    assert_eq!(diff(s16, 0, 0xFFFF), 1);
    let s31 = space31();
    assert!(s31.lt(0x7FFF_FFFF, 0));
    assert!(s31.gt(0, 0x7FFF_FFFF));
    assert!(!s31.lt(0, 0x7FFF_FFFF));
    assert!(!s31.gt(0x7FFF_FFFF, 0));
    assert_eq!(diff(s31, 0, 0x7FFF_FFFF), 1);
}

#[test]
fn a_closed_range_walks_forward_from_its_first() {
    let s16 = space16();
    assert!(s16.in_closed_range(5, 5, 5), "a one-element range holds it");
    assert!(!s16.in_closed_range(6, 5, 5));
    assert!(!s16.in_closed_range(4, 5, 5));
    assert!(s16.in_closed_range(7, 5, 9));
    assert!(!s16.in_closed_range(10, 5, 9));
    assert!(
        !s16.in_closed_range(5, 10, 5),
        "a last that precedes first is empty"
    );
    assert!(s16.in_closed_range(0, 0xFFFE, 1));
    assert!(s16.in_closed_range(1, 0xFFFE, 1));
    assert!(!s16.in_closed_range(2, 0xFFFE, 1));
    assert!(s16.in_closed_range(0xFFFE, 0xFFFE, 1));
    assert!(space31().in_closed_range(0, 0x7FFF_FFFE, 1));
    assert!(!space31().in_closed_range(2, 0x7FFF_FFFE, 1));
    assert!(s16.in_closed_range(0xFFFE, 0xFFFD, 1));
    assert!(s16.in_closed_range(0, 0xFFFD, 1));
    assert!(!s16.in_closed_range(2, 0xFFFD, 1));
    assert!(!s16.in_closed_range(5, 10, 3));
}

#[test]
fn addition_wraps_at_the_space_boundary() {
    assert_eq!(space16().add(0xFFFF, 1), 0);
    assert_eq!(space16().add(0xFFFF, 5), 4);
    assert_eq!(space31().add(0x7FFF_FFFF, 1), 0);
    assert_eq!(
        space31().add(u64::from(u32::MAX), u64::from(u32::MAX)),
        0x7FFF_FFFE
    );
}

#[test]
fn ordering_is_antisymmetric_across_widths() {
    for bits in [8u32, 16, 31] {
        let s = Modulus::try_new(bits).expect("a supported width");
        let half = s.modulus() / 2;
        assert!(!(s.gt(half, 0) && s.gt(0, half)), "bits={bits}");
        assert!(!(s.lt(half, 0) && s.lt(0, half)), "bits={bits}");
        assert!(!s.geq(half, 0) && !s.geq(0, half), "bits={bits}");
        assert!(!s.leq(half, 0) && !s.leq(0, half), "bits={bits}");
        assert!(s.gt(half - 1, 0) && s.lt(0, half - 1), "bits={bits}");
    }
    for (a, b) in [(0u64, 0u64), (5, 100), (0xFFFF, 3), (12345, 12340)] {
        assert_eq!(diff(space16(), a, b), -diff(space16(), b, a));
    }
}

#[test]
fn sixteen_bit_diff_matches_the_pre_consolidation_formula() {
    fn reference(a: u16, b: u16) -> i64 {
        let raw = (i64::from(a) - i64::from(b)).rem_euclid(1 << 16);
        if raw > 1 << 15 { raw - (1 << 16) } else { raw }
    }
    for a in (0..=u16::MAX).step_by(257) {
        for b in (0..=u16::MAX).step_by(251) {
            assert_eq!(diff(space16(), u64::from(a), u64::from(b)), reference(a, b));
        }
    }
}

#[test]
fn diff_masks_out_of_range_inputs() {
    assert_eq!(diff(space31(), 0x8000_0001, 0), 1);
}
