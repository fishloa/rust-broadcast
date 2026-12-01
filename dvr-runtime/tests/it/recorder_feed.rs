//! The recorder's feed and the wall-clock anchor of its poll.

use crate::support;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use broadcast_common::Timestamp;
use bytes::Bytes;
use dvr_runtime::fs::{FsArchive, LockRetry, RecorderSlot};
use dvr_runtime::{ArchiveContainer, ArchiveName, ProgrammeLatch, RecorderFeed};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk};

use crate::support::{cleanup, config, periods, temp_dir, ts_at};

const TF1: u16 = 0x0601;

fn trunk() -> Arc<Trunk> {
    let n = NonZeroUsize::new(16).expect("nonzero");
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(n)
            .with_timed_capacity(n)
            .with_sparse_capacity(n)
            .with_event_capacity(n)
            .with_part_capacity(n),
    )
}

#[test]
fn an_init_fed_twice_is_queued_once_and_the_first_covers_earlier_segments() {
    let feed = RecorderFeed::new(None, NonZeroUsize::MAX);
    feed.on_init(SegmentSeq::new(7), Bytes::from_static(b"A"));
    feed.on_init(SegmentSeq::new(8), Bytes::from_static(b"A"));
    assert_eq!(feed.queued_inits(), 1);
    feed.on_init(SegmentSeq::new(9), Bytes::from_static(b"B"));
    assert_eq!(feed.queued_inits(), 2);
    assert_eq!(feed.current_init(), Some(Bytes::from_static(b"B")));
    assert!(feed.has_input());
    feed.close();
    feed.on_init(SegmentSeq::new(10), Bytes::from_static(b"C"));
    assert_eq!(feed.queued_inits(), 0, "a closed feed queues nothing");
}

#[test]
fn the_latch_reports_the_present_event_once() {
    let ts_bytes = std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
        .expect("read genuine DVB-T capture");
    let mut latch = ProgrammeLatch::new(support::programme(TF1));
    latch.feed_ts(&ts_bytes);
    assert!(latch.is_pending());
    assert_eq!(latch.current().map(|e| e.event.event_id), Some(0x7857));
    assert!(matches!(
        latch.take(),
        Some(dvb_si::epg::PresentEventChange::Baseline(event)) if event.event.event_id == 0x7857
    ));
    latch.feed_ts(&ts_bytes);
    assert!(latch.take().is_none(), "the same event again is no change");
}

/// Segments that closed before the recorder's first poll are dated by when
/// they closed: the newest ends at the poll's wall time and each older one
/// sits its timeline distance before it. A later poll does not move the
/// anchor.
#[test]
fn a_late_first_poll_dates_the_backlog_from_the_newest_close() {
    let root = temp_dir("late-anchor");
    let trunk = trunk();
    let config = config(ArchiveContainer::Ts, 2, periods(4));
    let name = ArchiveName::new("late").expect("name");
    let mut slot = RecorderSlot::new(
        &root,
        name.clone(),
        config,
        &trunk,
        RecorderFeed::new(None, NonZeroUsize::MAX),
        LockRetry::new(Duration::from_secs(1), Duration::from_secs(1), 1),
    );
    let writer = trunk.segment_writer().expect("writer");
    let publish = |seq: u32| {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(vec![0x47u8; 188]),
                SegmentSeq::new(seq),
                Duration::from_secs(2),
                Timestamp::from_nanos(u64::from(seq - 1) * 2_000_000_000),
                false,
            ))
            .expect("publish");
    };
    for seq in 1..=3 {
        publish(seq);
    }
    slot.poll(Timestamp::ZERO, Some(ts_at(100)))
        .expect("backlog");
    publish(4);
    slot.poll(Timestamp::ZERO, Some(ts_at(500))).expect("live");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Ts, crate::support::CACHE);
    let walls: Vec<_> = archive
        .scan()
        .expect("scan")
        .segments
        .iter()
        .map(|s| s.wall.expect("dated"))
        .collect();
    assert_eq!(walls, [ts_at(94), ts_at(96), ts_at(98), ts_at(100)]);
    cleanup(&root);
}

const FLAP_CAP: usize = 4;
const FLAPS: u32 = 100_000;

#[test]
fn a_flapping_init_with_no_poll_keeps_only_the_newest_generations_and_counts_the_rest() {
    let cap = NonZeroUsize::new(FLAP_CAP).expect("nonzero");
    let feed = RecorderFeed::new(None, cap);
    let init = |flap: u32| {
        if flap.is_multiple_of(2) {
            Bytes::from_static(b"A")
        } else {
            Bytes::from_static(b"B")
        }
    };
    for flap in 0..FLAPS {
        feed.on_init(SegmentSeq::new(flap), init(flap));
    }
    assert_eq!(feed.queued_inits(), FLAP_CAP);
    assert_eq!(
        feed.inits_dropped(),
        u64::from(FLAPS) - u64::try_from(FLAP_CAP).expect("cap fits")
    );
    assert_eq!(feed.current_init(), Some(init(FLAPS - 1)));
}
