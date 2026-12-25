use std::num::{NonZeroU8, NonZeroU16, NonZeroU32, NonZeroUsize};

use broadcast_core::Profile;
use rtp_packet::{Discarded, SourceLimits, SourceSelector, Verdict};

type Selector = SourceSelector<(u32, u16)>;

fn limits(probation: u8, silence: u32) -> SourceLimits {
    SourceLimits::for_profile(Profile::Server)
        .with_probation(NonZeroU8::new(probation).unwrap())
        .with_silence(NonZeroU32::new(silence).unwrap())
}

/// One packet; what came out of the selector for it.
fn admit(s: &mut Selector, ssrc: u32, seq: u16) -> Out {
    let admission = s.admit(ssrc, seq, || (ssrc, seq));
    let discarded = admission.discarded;
    match admission.verdict {
        Verdict::First | Verdict::Current => Out::Followed(discarded),
        Verdict::Held => Out::Held(discarded),
        Verdict::Switch(takeover) => {
            assert!(takeover.held.iter().all(|&(of, _)| of == takeover.ssrc));
            assert_eq!(s.current(), Some(takeover.ssrc));
            Out::Switch(
                takeover.held.iter().map(|&(_, seq)| seq).collect(),
                takeover.resumes,
            )
        }
        other => panic!("{other:?}"),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Out {
    Followed(Vec<Discarded>),
    Held(Vec<Discarded>),
    Switch(Vec<u16>, bool),
}

fn run(s: &mut Selector, ssrc: u32, seqs: impl IntoIterator<Item = u16>) -> Vec<Out> {
    seqs.into_iter().map(|seq| admit(s, ssrc, seq)).collect()
}

fn following_one(limits: SourceLimits) -> Selector {
    let mut s = Selector::new(limits);
    run(&mut s, 1, 10..14);
    s
}

/// What the selector reports for `packets` packets of `ssrc`: the type is built by the crate only.
fn discarded(ssrc: u32, packets: u16) -> Discarded {
    let mut s = Selector::new(limits(200, 200));
    run(&mut s, ssrc + 1, [0]);
    run(&mut s, ssrc, 0..packets);
    s.reset().remove(0)
}

fn packets(discarded: &[Discarded]) -> Vec<(u32, u32)> {
    discarded.iter().map(|d| (d.ssrc, d.packets)).collect()
}

#[test]
fn a_restart_takes_over_after_its_probation_and_loses_nothing() {
    for n in 1..=5u8 {
        let mut s = following_one(limits(n, 64));
        let out = run(
            &mut s,
            2,
            (0..u16::from(n)).map(|k| 65_534u16.wrapping_add(k)),
        );
        let (last, before) = out.split_last().unwrap();
        assert!(before.iter().all(|o| *o == Out::Held(vec![])), "{n}");
        let all = (0..u16::from(n))
            .map(|k| 65_534u16.wrapping_add(k))
            .collect();
        assert_eq!(*last, Out::Switch(all, false), "{n}");
    }
}

#[test]
fn a_new_source_whose_packets_are_swapped_lost_or_repeated_is_not_held_back() {
    let swapped: Vec<u16> = (0..40u16).map(|n| n ^ 1).collect();
    let halved: Vec<u16> = (0..40u16).map(|n| n * 2).collect();
    let doubled: Vec<u16> = (0..40u16).map(|n| n / 2).collect();
    for (name, seqs, at) in [
        ("swapped", swapped, 2),
        ("lossy", halved, 2),
        ("doubled", doubled, 4),
    ] {
        let mut s = following_one(limits(3, 64));
        let out = run(&mut s, 2, seqs.iter().copied());
        let switch = out.iter().position(|o| matches!(o, Out::Switch(..)));
        assert_eq!(switch, Some(at), "{name}");
        let mut want: Vec<u16> = seqs[..=at].to_vec();
        want.sort_unstable();
        want.dedup();
        assert_eq!(out[at], Out::Switch(want, false), "{name}");
    }
}

#[test]
fn two_new_sources_in_turn_are_each_on_their_own_probation() {
    let mut s = following_one(limits(2, 64));
    assert_eq!(admit(&mut s, 2, 100), Out::Held(vec![]));
    assert_eq!(admit(&mut s, 3, 900), Out::Held(vec![]));
    assert_eq!(admit(&mut s, 2, 101), Out::Switch(vec![100, 101], false));
    for n in 0..500u16 {
        assert!(matches!(admit(&mut s, 3, 901 + n), Out::Held(_)), "{n}");
        assert!(matches!(admit(&mut s, 2, 102 + n), Out::Followed(_)), "{n}");
    }
}

#[test]
fn packets_beyond_the_window_do_not_prove_a_source() {
    let limits = limits(2, 64).with_sequence_window(NonZeroU16::new(5).unwrap());
    let mut s = following_one(limits);
    run(&mut s, 2, [100]);
    assert_eq!(admit(&mut s, 2, 106), Out::Held(vec![]));
    assert_eq!(admit(&mut s, 2, 95), Out::Switch(vec![95, 100, 106], false));
}

#[test]
fn a_silent_source_is_given_up_after_exactly_the_silence_whatever_comes() {
    for silence in [2u32, 7, 64] {
        type Sequence = fn(u32) -> (u32, u16);
        let mixes: [(&str, Sequence); 3] = [
            ("one source at random", |n| {
                (2, (n as u16).wrapping_mul(9973))
            }),
            ("a new source each time", |n| (n + 10, 5)),
            ("one packet for ever", |_| (2, 7)),
        ];
        for (name, mix) in mixes {
            let mut s = following_one(limits(2, silence));
            let mut n = 0;
            loop {
                n += 1;
                let (ssrc, seq) = mix(n);
                if matches!(admit(&mut s, ssrc, seq), Out::Switch(..)) {
                    break;
                }
                assert!(n < silence, "{name}: still waiting after {n} of {silence}");
            }
            assert_eq!(n, silence, "{name}: taken only by the silence");
        }
    }
}

#[test]
fn the_silence_is_never_less_than_the_probation() {
    let mut s = following_one(limits(4, 1));
    let out = run(&mut s, 2, 0..4);
    assert_eq!(out[3], Out::Switch(vec![0, 1, 2, 3], false));
    assert!(out[..3].iter().all(|o| matches!(o, Out::Held(_))));
}

#[test]
fn the_source_that_sent_most_is_taken_at_the_silence() {
    let mut s = following_one(limits(4, 6).with_sequence_window(NonZeroU16::MIN));
    run(&mut s, 2, [10, 20, 30]);
    run(&mut s, 3, [500]);
    run(&mut s, 2, [40]);
    assert_eq!(
        admit(&mut s, 3, 510),
        Out::Switch(vec![10, 20, 30, 40], false)
    );
    assert_eq!(s.current(), Some(2));
}

/// `(changes, packets)` of two sources that send in turn, `a` and `b` at a time.
fn changes(limits: SourceLimits, a: usize, b: usize, rounds: usize) -> (usize, usize) {
    let mut s = Selector::new(limits);
    let (mut next, mut changes, mut sent) = ([0u16, 30_000], 0, 0);
    for _ in 0..rounds {
        for (source, count) in [a, b].into_iter().enumerate() {
            for _ in 0..count {
                let out = admit(&mut s, source as u32 + 1, next[source]);
                next[source] = next[source].wrapping_add(1);
                changes += usize::from(matches!(out, Out::Switch(..)));
                sent += 1;
            }
        }
    }
    (changes, sent)
}

#[test]
fn of_two_streams_in_turn_one_is_soon_followed_for_good() {
    for a in [1, 2, 3, 4, 7, 20, 60, 127] {
        for b in [1, 2, 3, 4, 7, 20, 60, 127] {
            let limits = limits(2, 128);
            let (after_some, _) = changes(limits, a, b, 40);
            let (after_many, sent) = changes(limits, a, b, 400);
            assert!(after_some <= 7, "{a} {b}: {after_some}");
            if a < 64 && b < 64 {
                assert_eq!(after_some, after_many, "{a} {b}: settled");
            }
            assert!(after_many <= 7 + 2 * sent / 128, "{a} {b}: {after_many}");
        }
    }
    let (often, sent) = changes(limits(2, 128), 1000, 1000, 20);
    assert!(often <= 7 + 2 * sent / 128, "{often} of {sent}");
}

#[test]
fn a_stray_costs_the_followed_source_nothing_and_is_reported() {
    let mut s = following_one(limits(2, 8));
    let mut discarded = 0;
    for n in 0..200u16 {
        if n % 10 == 0 {
            assert!(matches!(
                admit(&mut s, 9, n.wrapping_mul(7919)),
                Out::Held(_)
            ));
        }
        let Out::Followed(more) = admit(&mut s, 1, 14 + n) else {
            panic!("{n}");
        };
        discarded += packets(&more).iter().map(|&(_, n)| n).sum::<u32>();
    }
    assert_eq!(
        discarded, 20,
        "each quiet for 8 packets of the followed one"
    );
    assert_eq!(s.held_packets(), 0);
}

#[test]
fn a_goodbye_lets_the_next_source_in_at_once_and_stops_nothing() {
    let mut s = following_one(limits(4, 64));
    assert_eq!(s.bye(1), None);
    assert_eq!(s.current(), Some(1));
    assert_eq!(admit(&mut s, 1, 14), Out::Followed(vec![]), "a straggler");
    assert_eq!(admit(&mut s, 2, 5), Out::Held(vec![]), "it goes on sending");
    s.bye(1);
    assert_eq!(admit(&mut s, 2, 6), Out::Switch(vec![5, 6], false));
    assert_eq!(
        admit(&mut s, 1, 15),
        Out::Held(vec![]),
        "the goodbye is used up"
    );
}

#[test]
fn a_goodbye_of_a_source_on_probation_forgets_it_and_says_so() {
    let mut s = following_one(limits(2, 64));
    admit(&mut s, 2, 500);
    let gone = s.bye(2).unwrap();
    assert_eq!((gone.ssrc, gone.packets), (2, 1));
    assert_eq!(s.bye(77), None);
    assert_eq!(admit(&mut s, 2, 501), Out::Held(vec![]));
    assert_eq!(admit(&mut s, 2, 502), Out::Switch(vec![501, 502], true));
}

#[test]
fn a_source_that_was_followed_before_or_lost_packets_resumes() {
    let mut s = following_one(limits(2, 64));
    assert_eq!(run(&mut s, 2, [0, 1])[1], Out::Switch(vec![0, 1], false));
    let back = run(&mut s, 1, 14..18);
    assert_eq!(back[3], Out::Switch(vec![14, 15, 16, 17], true));

    let mut s = following_one(limits(2, 64));
    run(&mut s, 2, [5]);
    assert_eq!(packets(&[s.bye(2).unwrap()]), [(2, 1)]);
    let mut s = following_one(limits(3, 64));
    run(&mut s, 2, [5]);
    let Out::Held(gone) = admit(&mut s, 2, 40_000) else {
        panic!();
    };
    assert_eq!(packets(&gone), [(2, 1)], "its numbering jumped");
    let out = run(&mut s, 2, [40_001, 40_002]);
    assert_eq!(out[1], Out::Switch(vec![40_000, 40_001, 40_002], true));
}

#[test]
fn the_memory_is_bounded_and_every_packet_is_accounted_for() {
    let limits = limits(3, 1000)
        .with_candidates(NonZeroUsize::new(3).unwrap())
        .with_held_packets(NonZeroUsize::new(20).unwrap());
    let mut s = following_one(limits);
    let (mut sent, mut gone, mut delivered) = (0u32, 0u32, 0usize);
    let mut random = 88_172_645_463_325_252u64;
    for n in 0..60_000u32 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let ssrc = 2 + (random % 7) as u32;
        sent += 1;
        let admission = s.admit(ssrc, n as u16, || (ssrc, n as u16));
        gone += admission.discarded.iter().map(|d| d.packets).sum::<u32>();
        match admission.verdict {
            Verdict::Switch(takeover) => delivered += takeover.held.len(),
            Verdict::Current => delivered += 1,
            _ => {}
        }
        assert!(s.held_packets() <= 20);
    }
    let rest = s.finish();
    delivered += rest.takeover.map_or(0, |t| t.held.len());
    gone += rest.discarded.iter().map(|d| d.packets).sum::<u32>();
    assert_eq!(delivered + gone as usize, sent as usize);
    assert!(gone > 0 && delivered > 0);
}

#[test]
fn the_end_of_the_stream_hands_out_what_was_heard_last() {
    let mut s = following_one(limits(3, 64));
    run(&mut s, 3, [70]);
    run(&mut s, 1, [14]);
    run(&mut s, 2, [5]);
    let end = s.finish();
    let takeover = end.takeover.unwrap();
    assert_eq!((takeover.ssrc, takeover.held), (2, vec![(2, 5)]));
    assert_eq!(packets(&end.discarded), [(3, 1)]);

    let mut s = following_one(limits(3, 64));
    run(&mut s, 2, [5]);
    run(&mut s, 1, [14]);
    let end = s.finish();
    assert!(
        end.takeover.is_none(),
        "the followed source was heard after it"
    );
    assert_eq!(packets(&end.discarded), [(2, 1)]);
    assert_eq!(s.current(), Some(1));

    let mut s = following_one(limits(3, 64));
    run(&mut s, 2, [5]);
    run(&mut s, 1, [14]);
    run(&mut s, 2, [6]);
    let end = s.finish();
    assert!(end.takeover.is_none(), "both were sending");
    assert_eq!(packets(&end.discarded), [(2, 2)]);
}

#[test]
fn reset_forgets_everything_and_says_what_was_held() {
    let mut s = following_one(limits(2, 64));
    admit(&mut s, 2, 500);
    assert_eq!(packets(&s.reset()), [(2, 1)]);
    assert_eq!((s.current(), s.held_packets()), (None, 0));
    assert_eq!(admit(&mut s, 2, 1), Out::Followed(vec![]));
}

#[test]
fn each_setter_changes_its_field() {
    let base = SourceLimits::for_profile(Profile::Server);
    assert_eq!(base.probation.get(), rtp_packet::MIN_SEQUENTIAL);
    let nz = NonZeroUsize::MIN;
    let all = [
        base.with_probation(NonZeroU8::MIN),
        base.with_sequence_window(NonZeroU16::MIN),
        base.with_candidates(nz),
        base.with_held_packets(nz),
        base.with_silence(NonZeroU32::MIN),
    ];
    for (i, a) in all.iter().enumerate() {
        assert_ne!(*a, base);
        assert!(all.iter().skip(i + 1).all(|b| a != b));
    }
}

#[test]
fn packets_from_before_the_followed_source_was_last_heard_prove_nothing() {
    let mut s = following_one(limits(2, 64));
    run(&mut s, 2, [100]);
    run(&mut s, 1, [14]);
    run(&mut s, 3, [900]);
    assert_eq!(admit(&mut s, 2, 101), Out::Held(vec![]));
    assert_eq!(
        admit(&mut s, 2, 102),
        Out::Switch(vec![100, 101, 102], false)
    );
}

#[test]
fn a_long_run_of_the_followed_source_alone_forgets_the_second_sender() {
    let quiet = 32u16;
    let mut s = Selector::new(limits(2, u32::from(quiet)));
    for n in 0..20u16 {
        run(&mut s, 1, n * 8..n * 8 + 8);
        run(&mut s, 2, n * 8..n * 8 + 8);
    }
    let followed = s.current().unwrap();
    let wait = |s: &mut Selector| {
        let out = run(s, 3, 500..540);
        out.iter()
            .position(|o| matches!(o, Out::Switch(..)))
            .unwrap()
            + 1
    };
    assert!(wait(&mut s.clone()) > 8, "both were heard a moment ago");
    run(&mut s, followed, 160..160 + 5 * quiet);
    assert_eq!(wait(&mut s), 2);
}

#[test]
fn a_source_that_lost_its_oldest_packets_to_the_bound_resumes() {
    let limits = limits(10, 12).with_held_packets(NonZeroUsize::new(4).unwrap());
    let mut s = following_one(limits);
    let out = run(&mut s, 2, 0..12);
    assert_eq!(out[4], Out::Held(vec![discarded(2, 2)]));
    let Out::Switch(held, resumes) = &out[11] else {
        panic!("{:?}", out[11]);
    };
    assert_eq!(held.last(), Some(&11));
    assert!(held.len() <= 4 && *resumes);
}

#[test]
fn the_source_with_fewest_packets_makes_room_for_another() {
    let limits = limits(5, 64).with_candidates(NonZeroUsize::new(2).unwrap());
    let mut s = following_one(limits);
    run(&mut s, 3, [70]);
    run(&mut s, 2, 0..3);
    assert_eq!(admit(&mut s, 4, 9), Out::Held(vec![discarded(3, 1)]));
    run(&mut s, 2, [3]);
    assert_eq!(admit(&mut s, 2, 4), Out::Switch(vec![0, 1, 2, 3, 4], false));
}

/// How many packets of `ssrc`, numbered from `from`, until it takes over, on a
/// copy so that the selector keeps its state.
fn wait_of(s: &Selector, ssrc: u32, from: u16) -> (usize, bool) {
    let mut s = s.clone();
    for n in 0..1000u16 {
        if let Out::Switch(_, resumes) = admit(&mut s, ssrc, from.wrapping_add(n)) {
            return (usize::from(n) + 1, resumes);
        }
    }
    panic!("{ssrc} never took over");
}

/// Two sources of which each, in turn, sends `cycle` packets alone and is then
/// replaced by the other; the packets the replacing source needed each time.
fn flapping(s: &mut Selector, cycle: usize, rounds: usize) -> Vec<usize> {
    let mut next = [1000u16, 30_000];
    let mut waits = Vec::new();
    for round in 0..rounds {
        let (gone, comes) = if round % 2 == 0 { (0, 1) } else { (1, 0) };
        if s.current() != Some(gone as u32 + 1) {
            run(s, gone as u32 + 1, [next[gone]]);
        }
        for _ in 0..cycle {
            admit(s, gone as u32 + 1, next[gone]);
            next[gone] = next[gone].wrapping_add(1);
        }
        let mut n = 0;
        loop {
            n += 1;
            let seq = next[comes];
            next[comes] = seq.wrapping_add(1);
            if matches!(admit(s, comes as u32 + 1, seq), Out::Switch(..)) {
                break;
            }
        }
        waits.push(n);
    }
    waits
}

#[test]
fn a_numbering_that_jumps_by_the_dropout_limit_starts_again_but_not_one_less() {
    let after = |first: u16, second: u16| {
        let mut s = following_one(limits(10, 200));
        run(&mut s, 2, [first]);
        match admit(&mut s, 2, second) {
            Out::Held(gone) => packets(&gone),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(after(100, 100 + 2999), []);
    assert_eq!(after(100, 100 + 3000), [(2, 1)]);
}

#[test]
fn a_numbering_that_goes_back_by_the_misorder_limit_starts_again_but_not_one_less() {
    let after = |back: u16| {
        let mut s = following_one(limits(10, 200));
        run(&mut s, 2, [1000]);
        match admit(&mut s, 2, 1000 - back) {
            Out::Held(gone) => packets(&gone),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(after(100), []);
    assert_eq!(after(101), [(2, 1)]);
}

#[test]
fn the_followed_source_alone_for_the_silence_halves_the_wait_and_not_one_packet_sooner() {
    let silence = 8usize;
    let mut s = following_one(limits(2, 8));
    let waits = flapping(&mut s, silence, 12);
    assert!(waits[2..].iter().all(|&w| w == 2), "{waits:?}");
    let mut s = following_one(limits(2, 8));
    let waits = flapping(&mut s, silence - 1, 12);
    assert_eq!(waits.last(), Some(&silence), "{waits:?}");
}

#[test]
fn the_wait_after_a_return_grows_to_the_silence_and_no_further() {
    let mut s = following_one(limits(2, 8));
    let waits = flapping(&mut s, 3, 12);
    assert_eq!(waits.last(), Some(&8), "{waits:?}");
    let followed = s.current().unwrap();
    run(&mut s, followed, 5000..5016);
    assert_eq!(wait_of(&s, 9, 500), (2, false));
    let mut slow = following_one(limits(2, 8));
    flapping(&mut slow, 3, 12);
    run(&mut slow, followed, 5000..5015);
    assert_eq!(
        wait_of(&slow, 9, 500),
        (4, false),
        "one packet short of two halvings"
    );
}

#[test]
fn the_memory_of_sources_left_holds_the_most_recent_ones_only() {
    let limits = limits(2, 64).with_candidates(NonZeroUsize::new(2).unwrap());
    let mut s = following_one(limits);
    for ssrc in [2, 3, 4] {
        assert!(matches!(run(&mut s, ssrc, [0, 1])[1], Out::Switch(..)));
    }
    assert_eq!(wait_of(&s, 1, 500), (2, false), "the oldest is forgotten");
    assert_eq!(wait_of(&s, 2, 500), (4, true));
    assert_eq!(wait_of(&s, 3, 500), (4, true));
}
