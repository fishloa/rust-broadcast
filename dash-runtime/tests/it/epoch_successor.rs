#![cfg(feature = "server")]
//! `PresentationEpoch::successor`: `startNumber`, the presentation start and the media timeline
//! start across consecutive programme changes (ISO/IEC 23009-1 §5.3.9.5.3).

use std::time::Duration;

use dash_runtime::server::{EpochError, PresentationEpoch};
use jiff::Timestamp;

const TARGET: Duration = Duration::from_secs(4);

fn origin() -> Timestamp {
    Timestamp::from_millisecond(3_000).expect("in range")
}

fn later() -> Timestamp {
    Timestamp::from_millisecond(9_000).expect("in range")
}

#[test]
fn the_first_programme_starts_at_its_own_first_number() {
    let first = PresentationEpoch::successor(None, 41, TARGET, origin()).expect("first");
    assert_eq!(first.seq_offset, 41);
    assert_eq!(first.first_number, 42);
    assert_eq!(first.media_start_ns, 0);
    assert_eq!(first.presentation_origin, origin());
}

#[test]
fn two_consecutive_changes_keep_the_presentation_and_advance_the_timeline() {
    let first = PresentationEpoch::successor(None, 41, TARGET, origin()).expect("first");
    let second = PresentationEpoch::successor(Some(first), 50, TARGET, later()).expect("second");
    assert_eq!(second.first_number, 42);
    assert_eq!(second.presentation_origin, origin());
    assert_eq!(second.seq_offset, 50);
    assert_eq!(second.media_start_ns, 9 * 4_000_000_000);

    let third = PresentationEpoch::successor(Some(second), 60, TARGET, later()).expect("third");
    assert_eq!(third.first_number, 42);
    assert_eq!(third.presentation_origin, origin());
    assert_eq!(third.media_start_ns, 19 * 4_000_000_000);
}

#[test]
fn an_archive_lift_above_the_live_value_advances_the_timeline_by_the_lift() {
    let first = PresentationEpoch::successor(None, 0, TARGET, origin()).expect("first");
    let lifted = PresentationEpoch::successor(Some(first), 100, TARGET, later()).expect("lifted");
    assert_eq!(lifted.media_start_ns, 100 * 4_000_000_000);
}

#[test]
fn a_regressing_numbering_is_a_typed_error() {
    let first = PresentationEpoch::successor(None, 41, TARGET, origin()).expect("first");
    assert_eq!(
        PresentationEpoch::successor(Some(first), 10, TARGET, later()).err(),
        Some(EpochError::numbering_regressed(11, 42))
    );
}

#[test]
fn overflow_is_a_typed_error_not_a_clamp() {
    assert_eq!(
        PresentationEpoch::successor(None, u64::MAX, TARGET, origin()).err(),
        Some(EpochError::NumberOverflow)
    );
    let first = PresentationEpoch::successor(None, 0, TARGET, origin()).expect("first");
    assert_eq!(
        PresentationEpoch::successor(Some(first), u64::MAX - 1, TARGET, later()).err(),
        Some(EpochError::MediaStartOverflow)
    );
}

#[test]
fn a_successor_starts_where_the_last_segment_of_its_predecessor_ended() {
    let first = PresentationEpoch::successor(None, 0, TARGET, origin()).expect("first");
    let reached = first.continued(7, 7 * 6_000_000_000);
    let next = PresentationEpoch::successor(Some(reached), 9, TARGET, later()).expect("next");
    assert_eq!(next.media_start_ns, 7 * 6_000_000_000 + 2 * 4_000_000_000);
    assert_eq!(next.first_number, first.first_number);
}
