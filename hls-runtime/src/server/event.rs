//! The inband event step a fMP4 origin runs over a resolved segment: the
//! segment's timed events, as `emsg` boxes spliced in after its `styp`
//! (ANSI/SCTE 214-1:2024 §7.7.3, `private/specs-verified/scte/dash/scte-214-1-2024.md`).
//!
//! A whole-segment request resolves to the segment's stored bytes, which are
//! the bytes every view of it must keep (an I-frame playlist's
//! `#EXT-X-BYTERANGE` is measured on them). The boxes are therefore a
//! *presentation* of the segment, produced on the way out and kept only in a
//! small cache keyed by the stored bytes' address, the event boxes and the
//! segment number, so a second viewer of a segment and event set gets the
//! same answer without copying it again.
//!
//! Only a SCTE-35-sourced event with a resolved presentation time
//! (`EventAnchor::Media`) is presented; the rest — a wall-clock-anchored or
//! unanchored event, and any other source — pass through untouched, as does
//! a segment with no such event.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use bytes::Bytes;
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{EventAnchor, Trunk};

struct Spliced {
    seq: u32,
    /// The segment as presented without events; held so its bytes identify
    /// it.
    source: Bytes,
    /// The serialized `emsg` boxes spliced in.
    events: Vec<u8>,
    result: Bytes,
}

/// Segments presented with their event boxes spliced in, kept per origin up
/// to the capacity its owner chose.
///
/// The cache never decides what a segment *is*: it only answers "this exact
/// stored byte string, with these exact event boxes" again. How many
/// presentations it keeps is the caller's policy ([`Self::new`]), never this
/// crate's.
pub struct SplicedSegments {
    entries: Mutex<VecDeque<Spliced>>,
    capacity: NonZeroUsize,
}

impl SplicedSegments {
    /// A cache keeping at most `capacity` presentations, evicting the oldest
    /// once it holds that many.
    #[must_use]
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            entries: Mutex::new(VecDeque::with_capacity(capacity.get())),
            capacity,
        }
    }

    /// The most presentations this cache keeps.
    #[must_use]
    pub fn capacity(&self) -> NonZeroUsize {
        self.capacity
    }

    /// How many presentations the cache currently holds; never more than
    /// [`Self::capacity`].
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// Whether the cache holds nothing: `true` before its first
    /// [`present_segment`] and for a segment with no event to present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The cached presentation of `segment` carrying `events`, if this exact
    /// pair was already produced.
    fn get(&self, seq: u32, segment: &[u8], events: &[u8]) -> Option<Bytes> {
        let entries = lock(&self.entries);
        entries
            .iter()
            .rev()
            .find(|cached| {
                cached.seq == seq
                    && cached.source.len() == segment.len()
                    && cached.source.as_ref() == segment
                    && cached.events == events
            })
            .map(|cached| cached.result.clone())
    }

    fn insert(&self, seq: u32, segment: Bytes, events: Vec<u8>, result: Bytes) {
        let mut entries = lock(&self.entries);
        if entries.len() >= self.capacity.get() {
            entries.pop_front();
        }
        entries.push_back(Spliced {
            seq,
            source: segment,
            events,
            result,
        });
    }
}

/// A poisoned cache lock is still consistent enough to read: the entries are
/// plain data the code never observes half-updated.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The serialized `emsg` boxes for `seq`'s resolved SCTE-35 events; empty
/// when the segment has none.
#[must_use]
pub fn segment_event_boxes(trunk: &Trunk, seq: SegmentSeq) -> Vec<u8> {
    let mut boxes = Vec::new();
    let mut used_ids: Vec<u32> = Vec::new();
    for entry in trunk.events_in_segment(seq) {
        let timed_metadata::event::SourcePayload::Scte35 { raw } = &entry.event.source else {
            continue;
        };
        let EventAnchor::Media(media_time) = entry.anchor else {
            continue;
        };
        let Ok(emsg) = timed_metadata::convert::event_emsg(
            raw,
            entry.event.id,
            media_time,
            entry.event.duration,
            &mut used_ids,
        ) else {
            continue;
        };
        boxes.extend_from_slice(&emsg);
    }
    boxes
}

/// `segment` as served for `seq`: the stored bytes with `seq`'s event boxes
/// spliced in after `styp`, or the stored bytes unchanged when it has none.
/// `cache` keeps the result so a repeated request copies nothing.
#[must_use]
pub fn present_segment(
    trunk: &Trunk,
    seq: SegmentSeq,
    segment: Bytes,
    cache: &SplicedSegments,
) -> Bytes {
    let events = segment_event_boxes(trunk, seq);
    if events.is_empty() {
        return segment;
    }
    if let Some(cached) = cache.get(seq.value(), &segment, &events) {
        return cached;
    }
    let spliced = Bytes::from(isobmff::segments::insert_event_message_boxes_after_styp(
        &segment, &events,
    ));
    cache.insert(seq.value(), segment, events, spliced.clone());
    spliced
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;
    use timed_metadata::{MediaDuration, MediaTime};

    /// Presentations the tests' caches keep: more than any test holds, so
    /// eviction is only ever what a test asks for.
    const SPLICED_TESTS_KEPT: usize = 16;

    use test_harness::values::nz;
    fn trunk_with_event_capacity(capacity: usize) -> Arc<Trunk> {
        Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(capacity)),
        )
    }

    fn splice_2002() -> Vec<u8> {
        test_fixtures::read("scte35/splice-insert-2002.bin")
    }

    fn segment() -> Bytes {
        Bytes::from_static(&[
            0, 0, 0, 16, b'f', b't', b'y', b'p', b'm', b's', b'd', b'h', 0, 0, 0, 0, 0, 0, 0, 8,
            b'f', b't', b'y', b'p', 0, 0, 0, 8, b's', b't', b'y', b'p', 0, 0, 0, 8, b'm', b'o',
            b'o', b'f', 0, 0, 0, 8, b'm', b'd', b'a', b't',
        ])
    }

    /// Where `styp` ends, read from the box headers rather than counted by
    /// hand.
    fn styp_end(source: &[u8]) -> usize {
        let mut offset = 0usize;
        while offset < source.len() {
            let (item, consumed) = isobmff::box_types::parse_box(&source[offset..]).expect("box");
            offset += consumed;
            if item.header.box_type.is(b"styp") {
                return offset;
            }
        }
        panic!("the synthetic segment carries a styp");
    }

    fn push_event(writer: &media_plane::trunk::TrunkWriter, raw: &[u8]) {
        let event = timed_metadata::TimedEvent::new(
            timed_metadata::EventKind::BreakStart,
            timed_metadata::SourcePayload::Scte35 { raw: raw.to_vec() },
        )
        .with_duration(MediaDuration::from_90khz_ticks(90_000));
        writer.publish_event(
            event,
            EventAnchor::Media(MediaTime::from_90khz_ticks(90_000)),
        );
    }

    #[test]
    fn a_segment_without_a_resolved_scte35_event_is_served_byte_identical() {
        let trunk = trunk_with_event_capacity(4);
        let source = segment();
        let cache = SplicedSegments::new(nz(SPLICED_TESTS_KEPT));
        assert_eq!(
            present_segment(&trunk, SegmentSeq::new(1), source.clone(), &cache),
            source
        );
    }

    #[test]
    fn a_resolved_event_is_spliced_in_right_after_styp_with_a_unique_id() {
        let trunk = trunk_with_event_capacity(4);
        let writer = trunk.writer().expect("the sample/event writer");
        trunk
            .segment_writer()
            .expect("the segment writer")
            .note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(90_000));
        let raw = splice_2002();
        push_event(&writer, &raw);
        push_event(&writer, &raw);
        let source = segment();
        let cache = SplicedSegments::new(nz(SPLICED_TESTS_KEPT));
        let presented = present_segment(&trunk, SegmentSeq::new(1), source.clone(), &cache);
        assert_ne!(presented, source);
        let boundary = styp_end(&source);
        assert_eq!(
            &presented[..boundary],
            &source[..boundary],
            "styp stays put"
        );
        assert!(
            presented[boundary..].starts_with(b"\x00\x00\x00\x5eemsg"),
            "the first box is spliced in immediately after styp"
        );
        assert!(
            presented.ends_with(&source[boundary..]),
            "everything that followed styp follows the boxes unchanged"
        );

        let boxes = segment_event_boxes(&trunk, SegmentSeq::new(1));
        let mut ids = Vec::new();
        let mut offset = 0usize;
        while offset < boxes.len() {
            let parsed = isobmff::emsg::EmsgBox::parse(&boxes[offset..]).expect("parses");
            assert_eq!(
                parsed.version(),
                isobmff::emsg::EmsgVersion::RepresentationRelative,
                "214-1 2024 §7.7.1(2) prohibits v0 for SCTE 35"
            );
            assert_eq!(parsed.event_duration, 90_000);
            let consumed = parsed.serialized_len();
            ids.push(parsed.id);
            offset += consumed;
        }
        assert_eq!(ids, vec![90_000, 90_001]);
        assert_eq!(
            present_segment(&trunk, SegmentSeq::new(1), source, &cache),
            presented,
            "a repeated request answers from the cache with the same bytes"
        );
    }

    #[test]
    fn an_unknown_event_duration_is_written_as_all_ones() {
        let trunk = trunk_with_event_capacity(4);
        let writer = trunk.writer().expect("the sample/event writer");
        trunk
            .segment_writer()
            .expect("the segment writer")
            .note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(90_000));
        let raw = splice_2002();
        let event = timed_metadata::TimedEvent::new(
            timed_metadata::EventKind::BreakEnd,
            timed_metadata::SourcePayload::Scte35 { raw: raw.to_vec() },
        );
        writer.publish_event(
            event,
            EventAnchor::Media(MediaTime::from_90khz_ticks(90_000)),
        );
        let boxes = segment_event_boxes(&trunk, SegmentSeq::new(1));
        let parsed = isobmff::emsg::EmsgBox::parse(&boxes).expect("one emsg");
        assert_eq!(parsed.event_duration, u32::MAX);
        assert_eq!(
            timed_metadata::convert::scte35_event_duration(&boxes).expect("duration"),
            None
        );
    }

    /// A cache hit needs the whole identity: the segment number, the exact
    /// source bytes and the exact event set. A hit on fewer of those serves
    /// bytes spliced for different media.
    #[test]
    fn the_spliced_cache_key_is_the_whole_segment_identity() {
        let cache = SplicedSegments::new(nz(SPLICED_TESTS_KEPT));
        let source = Bytes::from(vec![1u8, 2, 3, 4]);
        let events = vec![9u8, 9];
        let result = Bytes::from(vec![7u8, 7]);
        cache.insert(4, source.clone(), events.clone(), result.clone());
        assert_eq!(cache.get(4, &source, &events), Some(result.clone()));
        assert_eq!(
            cache.get(4, &Bytes::from(vec![9u8, 9, 9, 9]), &events),
            None,
            "the same length with different bytes is a different segment"
        );
        assert_eq!(
            cache.get(4, &Bytes::from(vec![1u8, 2, 3, 4]), &events),
            Some(result),
            "the cache answers by value: the same bytes in another allocation hit"
        );
        assert_eq!(
            cache.get(4, &source[..2], &events),
            None,
            "a shorter byte string is a different segment"
        );
        assert_eq!(cache.get(4, &source, &[0u8]), None, "different events");
        assert_eq!(cache.get(5, &source, &events), None, "different segment");
    }

    /// The cache keeps at most `capacity` entries, evicting the oldest: it
    /// must not grow without bound.
    #[test]
    fn the_spliced_cache_evicts_its_oldest_entry_at_capacity() {
        let cache = SplicedSegments::new(nz(SPLICED_TESTS_KEPT));
        let capacity = cache.capacity().get();
        let sources: Vec<Bytes> = (1..=capacity as u32 + 1)
            .map(|seq| Bytes::from(vec![seq as u8; 8]))
            .collect();
        for (index, source) in sources.iter().enumerate() {
            cache.insert(
                index as u32 + 1,
                source.clone(),
                Vec::new(),
                Bytes::from(vec![0u8; 2]),
            );
        }
        assert_eq!(
            cache.get(1, &sources[0], &[]),
            None,
            "the oldest entry must be evicted"
        );
        assert!(
            cache.get(2, &sources[1], &[]).is_some(),
            "everything inside the kept window must still hit"
        );
        assert!(
            cache
                .get(capacity as u32 + 1, &sources[capacity], &[])
                .is_some(),
            "the newest entry must hit"
        );
        assert_eq!(
            cache.len(),
            capacity,
            "the cache never exceeds its capacity"
        );
    }

    /// The capacity is the caller's, and it is honoured: a cache holding two
    /// evicts its oldest on the third insert.
    #[test]
    fn a_caller_capacity_of_two_evicts_on_the_third_insert() {
        let cache = SplicedSegments::new(nz(2));
        assert!(cache.is_empty(), "a fresh cache holds nothing");
        for seq in 1..=2u32 {
            cache.insert(
                seq,
                Bytes::from(vec![seq as u8; 4]),
                Vec::new(),
                Bytes::from(vec![0u8; 2]),
            );
        }
        assert_eq!(cache.len(), 2);
        assert!(
            cache.get(1, &[1u8; 4], &[]).is_some(),
            "both entries are inside a capacity of two"
        );
        cache.insert(
            3,
            Bytes::from(vec![3u8; 4]),
            Vec::new(),
            Bytes::from(vec![0u8; 2]),
        );
        assert_eq!(cache.len(), 2, "the third insert evicts before it stores");
        assert_eq!(
            cache.get(1, &[1u8; 4], &[]),
            None,
            "the oldest is the one evicted"
        );
        assert!(cache.get(2, &[2u8; 4], &[]).is_some());
        assert!(cache.get(3, &[3u8; 4], &[]).is_some());
    }

    #[test]
    fn an_unanchored_or_foreign_source_event_is_left_alone() {
        let trunk = trunk_with_event_capacity(4);
        let writer = trunk.writer().expect("the sample/event writer");
        let raw = splice_2002();
        writer.publish_event(
            timed_metadata::TimedEvent::new(
                timed_metadata::EventKind::BreakStart,
                timed_metadata::SourcePayload::Scte35 { raw: raw.clone() },
            )
            .with_id(2002),
            EventAnchor::Segment {
                segment_number: SegmentSeq::new(1),
                delta: 0,
            },
        );
        writer.publish_event(
            timed_metadata::TimedEvent::new(
                timed_metadata::EventKind::BreakStart,
                timed_metadata::SourcePayload::Scte35 { raw },
            )
            .with_id(2003),
            EventAnchor::Utc { utc_epoch_ms: 0 },
        );
        assert!(segment_event_boxes(&trunk, SegmentSeq::new(1)).is_empty());
    }
}
