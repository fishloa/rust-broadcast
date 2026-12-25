//! `SourceSelector`: a source of another SSRC is on probation before it takes
//! over (RFC 3550 §8.2, §A.1).

use core::num::NonZeroU8;
use rtp_packet::{Admit, MIN_SEQUENTIAL, SourceSelector};

fn selector(n: u8) -> SourceSelector<(u32, u16)> {
    SourceSelector::new(NonZeroU8::new(n).expect("non-zero"))
}

fn admit(s: &mut SourceSelector<(u32, u16)>, ssrc: u32, seq: u16) -> Admit<(u32, u16)> {
    s.admit(ssrc, seq, || (ssrc, seq))
}

#[test]
fn the_first_packet_is_followed_and_the_same_source_stays() {
    let mut s = selector(MIN_SEQUENTIAL);
    assert_eq!(admit(&mut s, 1, 10), Admit::First);
    assert_eq!(admit(&mut s, 1, 11), Admit::Current);
    assert_eq!(s.current(), Some(1));
}

#[test]
fn a_new_source_takes_over_after_the_probation_and_brings_what_was_held() {
    for n in 1..=6u8 {
        let mut s = selector(n);
        assert_eq!(admit(&mut s, 1, 10), Admit::First);
        for k in 0..n - 1 {
            assert_eq!(admit(&mut s, 2, 500 + u16::from(k)), Admit::Held, "{n} {k}");
            assert_eq!(s.current(), Some(1));
            assert_eq!(s.on_probation(), usize::from(k) + 1);
        }
        let held: Vec<(u32, u16)> = (0..n).map(|k| (2, 500 + u16::from(k))).collect();
        assert_eq!(
            admit(&mut s, 2, 500 + u16::from(n - 1)),
            Admit::Switch(held)
        );
        assert_eq!(s.current(), Some(2));
        assert_eq!(s.on_probation(), 0);
    }
}

#[test]
fn a_packet_of_the_followed_source_ends_the_probation() {
    let mut s = selector(3);
    admit(&mut s, 1, 10);
    assert_eq!(admit(&mut s, 2, 500), Admit::Held);
    assert_eq!(admit(&mut s, 2, 501), Admit::Held);
    assert_eq!(admit(&mut s, 1, 11), Admit::Current);
    assert_eq!(s.on_probation(), 0);
    assert_eq!(admit(&mut s, 2, 502), Admit::Held, "starts again");
    assert_eq!(s.on_probation(), 1);
}

#[test]
fn packets_out_of_sequence_or_of_another_source_start_the_probation_again() {
    let mut s = selector(3);
    admit(&mut s, 1, 10);
    assert_eq!(admit(&mut s, 2, 500), Admit::Held);
    assert_eq!(admit(&mut s, 2, 502), Admit::Held);
    assert_eq!(s.on_probation(), 1, "a gap");
    assert_eq!(admit(&mut s, 2, 502), Admit::Held);
    assert_eq!(s.on_probation(), 1, "a repeat");
    assert_eq!(admit(&mut s, 3, 503), Admit::Held);
    assert_eq!(s.on_probation(), 1, "another source replaces it");
    assert_eq!(admit(&mut s, 2, 503), Admit::Held);
    assert_eq!(s.current(), Some(1));
}

#[test]
fn the_sequence_wraps() {
    let mut s = selector(3);
    admit(&mut s, 1, 0);
    assert_eq!(admit(&mut s, 2, u16::MAX - 1), Admit::Held);
    assert_eq!(admit(&mut s, 2, u16::MAX), Admit::Held);
    assert_eq!(
        admit(&mut s, 2, 0),
        Admit::Switch(vec![(2, u16::MAX - 1), (2, u16::MAX), (2, 0)])
    );
}

#[test]
fn the_item_is_made_only_for_a_packet_that_is_held() {
    let mut made = 0;
    let mut selector = SourceSelector::<u8>::new(NonZeroU8::new(2).unwrap());
    for (ssrc, seq) in [(1, 0), (1, 1), (2, 9)] {
        selector.admit(ssrc, seq, || {
            made += 1;
            0u8
        });
    }
    assert_eq!(made, 1);
}

#[test]
fn a_goodbye_of_the_followed_source_lets_the_next_packet_in_at_once() {
    let mut s = selector(3);
    admit(&mut s, 1, 10);
    s.bye(9);
    assert_eq!(
        admit(&mut s, 2, 500),
        Admit::Held,
        "another source's goodbye"
    );
    s.bye(1);
    assert_eq!(s.current(), None);
    assert_eq!(s.on_probation(), 0);
    assert_eq!(admit(&mut s, 3, 7), Admit::First);
    assert_eq!(s.current(), Some(3));
}

#[test]
fn a_goodbye_of_a_source_on_probation_forgets_it() {
    let mut s = selector(2);
    admit(&mut s, 1, 10);
    admit(&mut s, 2, 500);
    s.bye(2);
    assert_eq!(admit(&mut s, 2, 501), Admit::Held);
}

#[test]
fn reset_forgets_everything() {
    let mut s = selector(2);
    admit(&mut s, 1, 10);
    admit(&mut s, 2, 500);
    s.reset();
    assert_eq!((s.current(), s.on_probation()), (None, 0));
    assert_eq!(admit(&mut s, 2, 1), Admit::First);
}

#[test]
fn however_many_sources_it_holds_no_more_than_the_probation() {
    let probation = 4;
    let mut s = selector(probation);
    admit(&mut s, 0, 0);
    let mut most = 0;
    for n in 1..100_000u32 {
        let verdict = admit(&mut s, n, n as u16);
        assert_eq!(verdict, Admit::Held);
        most = most.max(s.on_probation());
    }
    for n in 0..100_000u32 {
        let _ = admit(&mut s, 7, (n % 5) as u16 * 3);
        most = most.max(s.on_probation());
    }
    assert!(most < usize::from(probation), "{most}");
}

#[test]
fn a_hostile_source_that_sends_in_sequence_is_taken_after_exactly_the_probation() {
    let mut s = selector(4);
    admit(&mut s, 1, 0);
    let mut taken = None;
    for k in 0..10u16 {
        if let Admit::Switch(held) = admit(&mut s, 2, k) {
            taken = Some((k, held.len()));
            break;
        }
    }
    assert_eq!(taken, Some((3, 4)));
}
