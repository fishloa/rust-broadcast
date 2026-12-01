//! `ReorderBuffer` driven by the sequence numbers of the librist Simple
//! Profile capture (`private/fixtures/rist/rist-simple-profile-librist.bin`)
//! reordered and thinned, plus the 16-bit wrap.

use broadcast_core::Parse;
use rtp_packet::{ReorderBuffer, RtpPacket};

const FIXTURE: &str = "rist/rist-simple-profile-librist.bin";
const LEN_PREFIX: usize = 4;

fn capture_sequences() -> Option<Vec<u16>> {
    let path = test_fixtures::require(FIXTURE, "reorder")?;
    let file = std::fs::read(path).expect("read");
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < file.len() {
        let len = u32::from_be_bytes(file[at..at + LEN_PREFIX].try_into().unwrap()) as usize;
        let datagram = &file[at + LEN_PREFIX..at + LEN_PREFIX + len];
        out.push(
            RtpPacket::parse(datagram)
                .expect("RTP")
                .sequence_number
                .get(),
        );
        at += LEN_PREFIX + len;
    }
    Some(out)
}

fn offer(buffer: &mut ReorderBuffer<u16>, seq: u16, out: &mut Vec<u16>) {
    let distance = buffer.distance(seq);
    if distance == 0 {
        out.push(seq);
        buffer.advance();
        buffer.drain(|held| out.push(held));
    } else if distance > 0 {
        buffer.hold(distance, seq);
    }
}

#[test]
fn a_real_sequence_swapped_in_pairs_is_released_in_order() {
    let Some(sequences) = capture_sequences() else {
        return;
    };
    let mut buffer = ReorderBuffer::new();
    buffer.restart(sequences[0]);
    let mut out = Vec::new();
    for pair in sequences.chunks(2) {
        for &seq in pair.iter().rev() {
            offer(&mut buffer, seq, &mut out);
        }
    }
    assert_eq!(out, sequences);
    assert_eq!(buffer.held_len(), 0);
}

#[test]
fn skipping_a_real_hole_counts_exactly_what_was_dropped() {
    let Some(sequences) = capture_sequences() else {
        return;
    };
    let mut buffer = ReorderBuffer::new();
    buffer.restart(sequences[0]);
    let mut out = Vec::new();
    let mut lost = 0u64;
    for (n, &seq) in sequences.iter().enumerate() {
        if n % 100 == 50 {
            continue;
        }
        offer(&mut buffer, seq, &mut out);
        if buffer.held_len() > 0 {
            let (first, _) = buffer.first_held().expect("held");
            lost += buffer.skip_to(first).lost();
            buffer.drain(|held| out.push(held));
        }
    }
    let dropped: Vec<u16> = sequences
        .iter()
        .enumerate()
        .filter(|(n, _)| n % 100 == 50)
        .map(|(_, &s)| s)
        .collect();
    assert_eq!(lost, dropped.len() as u64);
    assert_eq!(out.len(), sequences.len() - dropped.len());
    assert!(out.iter().all(|s| !dropped.contains(s)));
}

#[test]
fn the_wrap_at_65535_is_an_ordinary_step() {
    let mut buffer = ReorderBuffer::new();
    buffer.restart(65_534);
    let mut out = Vec::new();
    for seq in [0u16, 65_535, 65_534, 2, 1] {
        offer(&mut buffer, seq, &mut out);
    }
    assert_eq!(out, [65_534, 65_535, 0, 1, 2]);
    assert_eq!(buffer.expected(), 3);
}

#[test]
fn a_packet_behind_the_expected_one_has_a_negative_distance_and_is_not_held() {
    let mut buffer: ReorderBuffer<u16> = ReorderBuffer::new();
    buffer.restart(100);
    assert_eq!(buffer.distance(99), -1);
    assert_eq!(buffer.distance(100), 0);
    assert_eq!(buffer.distance(100 + 32_767), 32_767);
}

#[test]
fn a_duplicate_is_reported_and_a_skip_reports_both_ends() {
    let mut buffer = ReorderBuffer::new();
    buffer.restart(10);
    buffer.hold(3, 13u16);
    assert!(buffer.holds(3));
    assert!(!buffer.holds(2));
    let skipped = buffer.skip_to(buffer.ext_ahead(3));
    assert_eq!(
        (skipped.from_seq, skipped.to_seq, skipped.lost()),
        (10, 13, 3)
    );
    assert_eq!((skipped.from_ext, skipped.to_ext), (0, 3));
    let mut out = Vec::new();
    buffer.drain(|held| out.push(held));
    assert_eq!(out, [13]);
    assert_eq!((buffer.expected(), buffer.expected_ext()), (14, 4));
}

#[test]
fn restart_forgets_what_was_held_and_set_expected_keeps_it() {
    let mut buffer = ReorderBuffer::new();
    buffer.restart(0);
    buffer.hold(5, 5u16);
    buffer.set_expected(200);
    assert_eq!(buffer.held_len(), 1);
    buffer.restart(7);
    assert_eq!(
        (buffer.held_len(), buffer.expected(), buffer.expected_ext()),
        (0, 7, 0)
    );
}

/// Skipping past a held packet gives it up too: `drain` is not left stopped on
/// a key below the expected count for ever, and a packet at or behind the
/// expected one is not held at all.
#[test]
fn a_skip_past_a_held_packet_leaves_the_buffer_drainable() {
    let mut buffer = ReorderBuffer::<u16>::new();
    buffer.hold(3, 3);
    buffer.hold(1, 1);
    buffer.skip_to(2);
    buffer.hold(buffer.distance(1), 99);
    assert_eq!(buffer.held_len(), 1, "only packet 3 is held");
    buffer.skip_to(3);
    let mut out = Vec::new();
    buffer.drain(|held| out.push(held));
    assert_eq!(out, [3]);
}

#[test]
fn a_packet_exactly_half_the_sequence_space_away_is_ahead() {
    let mut buffer: ReorderBuffer<u16> = ReorderBuffer::new();
    buffer.restart(100);
    let half: u16 = 1 << 15;
    assert_eq!(buffer.distance(100u16.wrapping_add(half)), i64::from(half));
    assert_eq!(
        buffer.distance(100u16.wrapping_add(half).wrapping_add(1)),
        i64::from(half) + 1 - (1 << 16)
    );
    assert_eq!(
        buffer.distance(100u16.wrapping_add(half) - 1),
        i64::from(half) - 1
    );
}
