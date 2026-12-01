//! `MonoUtc`'s anchor arithmetic at its edges.

use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;

#[test]
fn the_anchor_moves_by_exactly_the_elapsed_microseconds() {
    let anchor_utc = jiff::Timestamp::from_microsecond(1_686_227_696_000_000).expect("in range");
    let mapping = MonoUtc::new(Instant::from_micros(1_000_000), anchor_utc);
    assert_eq!(
        mapping.utc_at(Instant::from_micros(999_999)),
        jiff::Timestamp::from_microsecond(1_686_227_695_999_999).expect("in range")
    );
    assert_eq!(
        mapping.utc_at(Instant::from_micros(1_000_001)),
        jiff::Timestamp::from_microsecond(1_686_227_696_000_001).expect("in range")
    );
    assert_eq!(
        mapping.mono_for_utc(anchor_utc),
        Instant::from_micros(1_000_000)
    );
}

#[test]
fn a_reading_off_the_wall_clock_saturates_at_its_own_edge() {
    let late = MonoUtc::new(Instant::from_micros(0), jiff::Timestamp::MAX);
    assert_eq!(
        late.utc_at(Instant::from_micros(u64::MAX)),
        jiff::Timestamp::MAX
    );
    let early = MonoUtc::new(Instant::from_micros(u64::MAX), jiff::Timestamp::MIN);
    assert_eq!(early.utc_at(Instant::ZERO), jiff::Timestamp::MIN);
}

#[test]
fn mono_utc_maps_both_directions() {
    let mono = Instant::from_micros(1_000);
    let utc = jiff::Timestamp::from_microsecond(5).unwrap();
    let m = MonoUtc::new(mono, utc);
    assert_eq!(m.utc_at(Instant::from_micros(1_000)), utc);
    assert_eq!(
        m.utc_at(Instant::from_micros(1_005)),
        jiff::Timestamp::from_microsecond(10).unwrap()
    );
    assert_eq!(m.mono_for_utc(utc), mono);
    assert_eq!(
        m.mono_for_utc(jiff::Timestamp::from_microsecond(10).unwrap()),
        Instant::from_micros(1_005)
    );
}

#[test]
fn mono_utc_before_anchor_is_negative() {
    let mono = Instant::from_micros(1_000);
    let utc = jiff::Timestamp::from_microsecond(5).unwrap();
    let m = MonoUtc::new(mono, utc);
    assert_eq!(
        m.utc_at(Instant::from_micros(995)),
        jiff::Timestamp::from_microsecond(0).unwrap()
    );
    assert!(m.utc_at(Instant::from_micros(995)) < m.utc);
}
