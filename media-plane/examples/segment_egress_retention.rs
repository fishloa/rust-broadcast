//! Publish segments into a `Trunk`, serve them through egress traits, and hand
//! evicted segments to a retention sink. All inputs are synthetic.

use std::sync::{Arc, Mutex};

use broadcast_core::stage::Instant;
use bytes::Bytes;
use media_plane::egress::{AwaitPolicy, CachePolicy, EgressResponse, SegmentEgress, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::retention::{
    Retention, RetentionDriver, SegmentLocation, SegmentSink, SinkOutcome,
};
use media_plane::trunk::SegmentWriter;
use media_plane::{
    ArchiveOverrun, SegmentCursor, SegmentCursorItem, SegmentEntry, Trunk, TrunkConfig, TrunkLimits,
};

const CAPACITY: usize = 8;
const STALL_WAIT_SECS: u64 = 30;
const SEGMENTS: u32 = 3;
const SEGMENT_SECS: u64 = 1;
const COLD_WINDOW_SECS: u64 = 5;
const MAX_COLD_WINDOW_SECS: u64 = 10;
const REQUEST: u32 = 2;

fn config() -> TrunkConfig {
    TrunkConfig::new(
        TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(test_harness::values::nz(CAPACITY))
            .with_sparse_capacity(test_harness::values::nz(CAPACITY))
            .with_segment_capacity(test_harness::values::nz(CAPACITY))
            .with_event_capacity(test_harness::values::nz(CAPACITY))
            .with_part_capacity(test_harness::values::nz(CAPACITY))
            .with_waiter_capacity(test_harness::values::nz(CAPACITY))
            .with_handover_log_capacity(test_harness::values::nz(CAPACITY))
            .with_track_change_log_capacity(test_harness::values::nz(CAPACITY))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(STALL_WAIT_SECS)),
    )
}

struct SegmentServer {
    cursor: Mutex<SegmentCursor>,
}

impl ServedEgress for SegmentServer {
    type Request = SegmentSeq;
    type Body = Bytes;

    fn resolve(
        &self,
        request: Self::Request,
        _now: Instant,
        _await_policy: AwaitPolicy,
    ) -> EgressResponse<Self::Body> {
        let mut cursor = self.cursor.lock().expect("cursor lock is not poisoned");
        while let Some(item) = cursor.poll() {
            match item {
                SegmentCursorItem::Segment(entry)
                    if entry.sequence_number.value() == request.value() =>
                {
                    return EgressResponse::Ready {
                        body: entry.bytes,
                        cache: CachePolicy::Immutable,
                    };
                }
                SegmentCursorItem::Lagged { .. } | SegmentCursorItem::Gap { .. } => continue,
                _ => continue,
            }
        }
        EgressResponse::NotFound
    }
}

struct RecordingEgress(Vec<u32>);

impl SegmentEgress for RecordingEgress {
    type Error = std::convert::Infallible;

    fn on_segment(&mut self, item: &SegmentCursorItem) -> Result<(), Self::Error> {
        if let SegmentCursorItem::Segment(entry) = item {
            self.0.push(entry.sequence_number.value());
        }
        Ok(())
    }
}

struct RecordingSink(Arc<Mutex<Vec<u32>>>);

impl SegmentSink for RecordingSink {
    fn offer(&mut self, entry: &SegmentEntry) -> SinkOutcome {
        self.0
            .lock()
            .expect("sink lock is not poisoned")
            .push(entry.sequence_number.value());
        SinkOutcome::Taken
    }
}

fn publish(writer: &SegmentWriter) {
    for seq in 1..=SEGMENTS {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(vec![seq as u8; 4]),
                SegmentSeq::new(seq),
                std::time::Duration::from_secs(SEGMENT_SECS),
                Instant::from_nanos(u64::from(seq)),
                false,
            ))
            .expect("strictly increasing sequence");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let trunk = Arc::new(Trunk::new(config()));
    let _sample_writer: media_plane::TrunkWriter =
        trunk.writer().expect("the single sample writer");
    let _sample_cursor: media_plane::SampleCursor = trunk.subscribe();
    let writer = trunk.segment_writer().expect("the first segment writer");
    let mut cursor = trunk.subscribe_segments();
    let server = SegmentServer {
        cursor: Mutex::new(trunk.subscribe_segments()),
    };
    let handed_off = Arc::new(Mutex::new(Vec::new()));
    let mut retention = RetentionDriver::new(
        &trunk,
        Retention::Tiered {
            on_overrun: ArchiveOverrun::Gap,
            cold_window: std::time::Duration::from_secs(COLD_WINDOW_SECS),
        },
        RecordingSink(Arc::clone(&handed_off)),
        std::time::Duration::from_secs(MAX_COLD_WINDOW_SECS),
    )?
    .expect("tiered retention builds a driver");
    publish(&writer);

    let mut counts = Vec::new();
    let mut egress = RecordingEgress(Vec::new());
    while let Some(item) = cursor.poll() {
        egress.on_segment(&item)?;
        if let SegmentCursorItem::Segment(entry) = item {
            counts.push(entry.sequence_number.value());
        }
    }
    let EgressResponse::Ready { body, cache } = server.resolve(
        SegmentSeq::new(REQUEST),
        Instant::ZERO,
        AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
    ) else {
        return Err("segment 2 was published".into());
    };
    println!(
        "read {:?}, served {} bytes ({})",
        counts,
        body.len(),
        cache.name()
    );

    retention.drive(Instant::ZERO);
    assert_eq!(
        retention.locate(SegmentSeq::new(REQUEST), Instant::ZERO),
        SegmentLocation::Cold
    );
    let handed_off = handed_off.lock().expect("sink lock is not poisoned");
    println!("retention handed off {:?}", *handed_off);
    assert_eq!(*handed_off, counts);
    Ok(())
}
