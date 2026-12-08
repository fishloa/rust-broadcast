//! Planning a segment allocates the same however many closed periods the
//! writer remembers: the retention check reads the ledger in place.

use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::writer::{PlanOutcome, Step};
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveWriter, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentCursorItem, SegmentEntry};
use test_alloc::ThreadCounting;

#[global_allocator]
static A: ThreadCounting = ThreadCounting::new();

const SMALL_LEDGER: u32 = 5;
const LARGE_LEDGER: u32 = 3000;
const SEGMENT_BYTES: usize = 64;
const SEGMENT_SECS: u64 = 2;
const STORE_RETRIES: u8 = 3;
const NUMBERING_SLACK_BYTES: usize = 1024;

fn entry(seq: u32) -> SegmentCursorItem {
    SegmentCursorItem::Segment(SegmentEntry::new(
        Bytes::from(vec![0x47u8; SEGMENT_BYTES]),
        SegmentSeq::new(seq),
        Duration::from_secs(SEGMENT_SECS),
        Instant::from_nanos(u64::from(seq) * SEGMENT_SECS * 1_000_000_000),
        false,
    ))
}

fn step(writer: &mut ArchiveWriter, seq: u32) {
    let Ok(Step::Execute(plan)) = writer.on_item(Instant::ZERO, None, &entry(seq)) else {
        panic!("a segment plans a write");
    };
    writer
        .complete(plan.id, PlanOutcome::Done)
        .expect("complete");
}

fn bytes_to_plan_one_segment(closed_periods: u32) -> usize {
    let retention = RetentionLimits::unlimited().with_periods(NonZeroUsize::MAX);
    let config = ArchiveConfig::for_profile(
        broadcast_core::Profile::Headend,
        ArchiveContainer::Ts,
        Duration::from_secs(SEGMENT_SECS),
    )
    .with_retention(retention)
    .with_store_retries(STORE_RETRIES)
    .with_max_queued_inits(NonZeroUsize::MIN)
    .with_max_playlist_bytes(test_harness::limits::hls().max_playlist_bytes)
    .with_period_duration(Some(Duration::from_secs(u64::MAX / 2)));
    let mut writer = ArchiveWriter::new(config).expect("writer");
    let mut seq = 0u32;
    for _ in 0..=closed_periods {
        step(&mut writer, seq);
        seq += 2;
    }
    ThreadCounting::reset();
    step(&mut writer, seq);
    ThreadCounting::snapshot().bytes
}

#[test]
fn planning_a_segment_allocates_the_same_whatever_the_closed_period_count() {
    let small = bytes_to_plan_one_segment(SMALL_LEDGER);
    let large = bytes_to_plan_one_segment(LARGE_LEDGER);
    assert!(
        large <= small + NUMBERING_SLACK_BYTES,
        "{large} bytes with {LARGE_LEDGER} closed periods against {small} with {SMALL_LEDGER}"
    );
}
