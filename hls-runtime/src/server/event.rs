//! The inband event step a fMP4 origin runs over a resolved segment: the
//! segment's timed events, as `emsg` boxes spliced in after its `styp`
//! (ANSI/SCTE 214-3 §8.3.3).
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
use std::sync::Mutex;

use bytes::Bytes;
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{EventAnchor, Trunk};

/// How many spliced segments one origin keeps: enough for the live edge's
/// segments across every track, so a request for a segment already spliced
/// for another viewer copies nothing.
pub const SPLICED_SEGMENTS_KEPT: usize = 16;

struct Spliced {
    seq: u32,
    /// The segment as presented without events; held so its bytes identify
    /// it.
    source: Bytes,
    /// The serialized `emsg` boxes spliced in.
    events: Vec<u8>,
    result: Bytes,
}

/// Segments presented with their event boxes spliced in, kept per origin.
///
/// The cache never decides what a segment *is*: it only answers "this exact
/// stored byte string, with these exact event boxes" again.
pub struct SplicedSegments {
    entries: Mutex<VecDeque<Spliced>>,
}

impl Default for SplicedSegments {
    fn default() -> Self {
        Self::with_capacity(SPLICED_SEGMENTS_KEPT)
    }
}

impl SplicedSegments {
    /// A cache keeping at most `capacity` segments.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let mut entries = VecDeque::new();
        entries.reserve_exact(capacity.min(SPLICED_SEGMENTS_KEPT));
        Self {
            entries: Mutex::new(entries),
        }
    }

    /// How many segments the cache currently holds.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// Always `false`: a cache may legitimately hold nothing.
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
        if entries.len() >= SPLICED_SEGMENTS_KEPT {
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
    use media_plane::trunk::TrunkConfig;
    use std::num::NonZeroUsize;
    use std::sync::Arc;
    use timed_metadata::{MediaDuration, MediaTime};

    fn nz(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).expect("test capacity must be non-zero")
    }

    fn trunk_with_event_capacity(capacity: usize) -> Arc<Trunk> {
        Trunk::new(
            TrunkConfig::default()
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
        .with_duration(MediaDuration(90_000));
        writer.publish_event(event, EventAnchor::Media(MediaTime(90_000)));
    }

    #[test]
    fn a_segment_without_a_resolved_scte35_event_is_served_byte_identical() {
        let trunk = trunk_with_event_capacity(4);
        let source = segment();
        assert_eq!(
            present_segment(
                &trunk,
                SegmentSeq::new(1),
                source.clone(),
                &Default::default()
            ),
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
            .note_segment_start(SegmentSeq::new(1), MediaTime(90_000));
        let raw = splice_2002();
        push_event(&writer, &raw);
        push_event(&writer, &raw);
        let source = segment();
        let cache = SplicedSegments::default();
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
