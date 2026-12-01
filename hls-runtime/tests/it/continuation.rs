#![cfg(feature = "server")]
//! The numbering a successor origin starts from (RFC 8216bis §6.2.2): the previous origin's tail,
//! never at or below an archive's numbers, across consecutive programme changes.

use hls_runtime::server::{
    ContinuationError, HlsContinuation, MAX_MEDIA_SEQUENCE_OFFSET, OriginTail,
};

#[test]
fn no_previous_and_no_bounds_starts_from_zero() {
    let start = HlsContinuation::after(None, &[]).expect("continuation");
    assert_eq!(start.media_sequence_offset(), 0);
    assert_eq!(start.discontinuity_sequence(), 0);
}

#[test]
fn two_consecutive_changes_keep_climbing() {
    let first = HlsContinuation::after(None, &[]).expect("first");
    let after_first = OriginTail::new(first.media_sequence_offset() + 5, 2);
    let second = HlsContinuation::after(Some(after_first), &[]).expect("second");
    assert_eq!(second.media_sequence_offset(), 5);
    assert_eq!(second.discontinuity_sequence(), 2);

    let after_second = OriginTail::new(second.media_sequence_offset() + 3, 3);
    let third = HlsContinuation::after(Some(after_second), &[]).expect("third");
    assert_eq!(third.media_sequence_offset(), 8);
    assert_eq!(third.discontinuity_sequence(), 3);
}

#[test]
fn an_archive_above_the_live_value_wins() {
    let live = OriginTail::new(10, 4);
    let lifted = HlsContinuation::after(Some(live), &[3, 90, 41]).expect("lifted");
    assert_eq!(lifted.media_sequence_offset(), 90);
    assert_eq!(lifted.discontinuity_sequence(), 4);

    let next = OriginTail::new(lifted.media_sequence_offset() + 2, 4);
    let again = HlsContinuation::after(Some(next), &[90]).expect("again");
    assert_eq!(again.media_sequence_offset(), 92);
}

#[test]
fn an_archive_alone_lifts_the_first_origin() {
    let first = HlsContinuation::after(None, &[41]).expect("first");
    assert_eq!(first.media_sequence_offset(), 41);
    assert_eq!(first.discontinuity_sequence(), 0);
}

#[test]
fn the_largest_offset_is_accepted_and_one_more_is_refused() {
    assert!(HlsContinuation::after(None, &[MAX_MEDIA_SEQUENCE_OFFSET]).is_ok());
    assert_eq!(
        HlsContinuation::after(Some(OriginTail::new(MAX_MEDIA_SEQUENCE_OFFSET + 1, 0)), &[]),
        Err(ContinuationError::MediaSequenceExhausted {
            requested: MAX_MEDIA_SEQUENCE_OFFSET + 1
        })
    );
}
