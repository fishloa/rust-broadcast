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

use broadcast_common::clock33::PTS_TIMESCALE;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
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
///
/// `seq`'s bytes are read back from the trunk's segment log for the
/// segment's own track start; see [`segment_event_boxes_of`].
#[must_use]
pub fn segment_event_boxes(trunk: &Trunk, seq: SegmentSeq) -> Vec<u8> {
    match trunk.segment(seq) {
        Some(entry) => segment_event_boxes_of(trunk, seq, &entry.bytes),
        None => Vec::new(),
    }
}

/// The serialized `emsg` boxes for `seq`'s resolved SCTE-35 events, whose
/// segment's bytes are `segment`; empty when the segment has none.
///
/// A box's `presentation_time` is the event's media presentation time on the
/// timeline of the track carrying the box — the timeline of the samples of
/// its segment — in that track's timescale (ANSI/SCTE 214-1:2024 §7.7.3(3),
/// `private/specs-verified/scte/dash/scte-214-1-2024.md`; ISO/IEC 23009-1
/// §5.10.3.3.4): the earliest presentation time of the segment on that
/// timeline (its `tfdt` plus the earliest of its samples' presentation times
/// less the `tfdt`, from the segment's own bytes) plus the event's distance
/// from the segment's source start — its earliest presentation time on the
/// source's 90 kHz clock, [`Trunk::segment_start_time`]. That is the affine
/// map the samples of the segment follow: a sample's served presentation time
/// is its source presentation time less the same constant, however the
/// pictures are reordered. An event of a segment whose start on that timeline
/// is not known is left out rather than stamped with a time that would fire
/// at the wrong moment.
#[must_use]
pub fn segment_event_boxes_of(trunk: &Trunk, seq: SegmentSeq, segment: &[u8]) -> Vec<u8> {
    let mut boxes = Vec::new();
    let mut used_ids: Vec<u32> = Vec::new();
    let Some(track) = carrying_track(trunk) else {
        return boxes;
    };
    let start = segment_track_timing(segment, track.track_id)
        .map(|(tfdt, ept)| i128::from(tfdt) + i128::from(ept))
        .or_else(|| {
            trunk.segment(seq).map(|entry| {
                i128::from(rescale_u64(
                    entry.timeline_position.as_nanos(),
                    Timescale::NANOS,
                    track.timescale,
                    Rounding::Nearest,
                ))
            })
        });
    let Some(start) = start else {
        return boxes;
    };
    let Some(source_start) = trunk.segment_start_time(seq) else {
        return boxes;
    };
    for entry in trunk.events_in_segment(seq) {
        let timed_metadata::event::SourcePayload::Scte35 { raw } = &entry.event.source else {
            continue;
        };
        let EventAnchor::Media(media_time) = entry.anchor else {
            continue;
        };
        let offset = media_time
            .ticks_90khz()
            .saturating_sub(source_start.ticks_90khz());
        let presentation_time = u64::try_from(start.saturating_add(i128::from(rescale_u64(
            offset,
            PTS_TIMESCALE,
            track.timescale,
            Rounding::Nearest,
        ))))
        .unwrap_or(0);
        let duration = entry.event.duration.map(|d| {
            rescale_u64(
                d.ticks_90khz(),
                PTS_TIMESCALE,
                track.timescale,
                Rounding::Nearest,
            )
        });
        let Ok(emsg) = timed_metadata::convert::event_emsg_at(
            raw,
            entry.event.id,
            presentation_time,
            track.timescale,
            duration,
            &mut used_ids,
        ) else {
            continue;
        };
        boxes.extend_from_slice(&emsg);
    }
    boxes
}

/// The track a segment's `emsg` boxes are stamped on: the video track when
/// the programme has one (the AdaptationSet the MPD declares the inband event
/// stream on), else the first track that is not audio, else the first track.
/// `None` when the programme's tracks are not known yet.
fn carrying_track(trunk: &Trunk) -> Option<transmux::TrackSpec> {
    let tracks = trunk.tracks();
    let video = tracks.iter().find(|t| t.config.is_video());
    video
        .or_else(|| tracks.iter().find(|t| !t.config.is_audio()))
        .or_else(|| tracks.first())
        .cloned()
}

/// The `tfdt` (`baseMediaDecodeTime`) of `track` in `segment`'s first fragment
/// and the earliest presentation time of its samples less that `tfdt`, both in
/// the track's timescale: the decode time the samples of that track start at,
/// and how far before it (below zero) or after it the first picture of the
/// track is presented (`decode time + composition offset`). `None` when the
/// segment does not parse or carries no such fragment.
fn segment_track_timing(segment: &[u8], track: TrackId) -> Option<(u64, i64)> {
    let mut first_tfdt: Option<u64> = None;
    let mut earliest: Option<i64> = None;
    for moof in isobmff::BoxIter::new(segment).filter_map(Result::ok) {
        if !moof.header.box_type.is(&isobmff::segments::MOOF) {
            continue;
        }
        for traf in isobmff::BoxIter::new(moof.payload()).filter_map(Result::ok) {
            if !traf.header.box_type.is(&isobmff::movie_fragment::TRAF) {
                continue;
            }
            let mut tfhd = None;
            let mut tfdt = None;
            let mut runs: Vec<&[u8]> = Vec::new();
            for child in isobmff::BoxIter::new(traf.payload()).filter_map(Result::ok) {
                let kind = child.header.box_type;
                if kind.is(&isobmff::movie_fragment::TFHD) {
                    tfhd = isobmff::movie_fragment::TrackFragmentHeaderBox::parse_body(
                        child.payload(),
                    )
                    .ok();
                } else if kind.is(&isobmff::movie_fragment::TFDT) {
                    tfdt =
                        isobmff::movie_fragment::TrackFragmentBaseMediaDecodeTimeBox::parse_body(
                            child.payload(),
                        )
                        .ok();
                } else if kind.is(&isobmff::movie_fragment::TRUN) {
                    runs.push(child.payload());
                }
            }
            let (Some(tfhd), Some(tfdt)) = (tfhd, tfdt) else {
                continue;
            };
            if tfhd.track_id != track {
                continue;
            }
            let base = tfdt.base_media_decode_time();
            first_tfdt.get_or_insert(base);
            let default_duration = i64::from(tfhd.default_sample_duration.unwrap_or(0));
            let mut dts = i64::try_from(base).ok()?;
            for run in runs {
                let (next, low) = run_earliest(run, dts, default_duration)?;
                dts = next;
                if let Some(low) = low {
                    earliest = Some(earliest.map_or(low, |at| at.min(low)));
                }
            }
        }
    }
    let first_tfdt = first_tfdt?;
    let earliest = earliest?;
    Some((
        first_tfdt,
        earliest.saturating_sub(i64::try_from(first_tfdt).ok()?),
    ))
}

/// The decode time after the samples of one `trun`, and the earliest of their
/// presentation times (`decode time + composition offset`), starting from
/// `dts`. `None` when the run is malformed; `None` for the earliest time when
/// the run states no decode time or offset to place a sample at.
fn run_earliest(run: &[u8], dts: i64, default_duration: i64) -> Option<(i64, Option<i64>)> {
    use isobmff::movie_fragment::{
        TRUN_DATA_OFFSET_PRESENT, TRUN_FIRST_SAMPLE_FLAGS_PRESENT,
        TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT, TRUN_SAMPLE_DURATION_PRESENT,
        TRUN_SAMPLE_FLAGS_PRESENT, TRUN_SAMPLE_SIZE_PRESENT,
    };
    const WORD: usize = 4;
    const VERSION_AT: usize = 0;
    const FLAGS_AT: usize = 1;
    const COUNT_AT: usize = 4;
    const HEADER_LEN: usize = 8;
    let version = *run.get(VERSION_AT)?;
    let flags = u32::from_be_bytes([
        0,
        *run.get(FLAGS_AT)?,
        *run.get(FLAGS_AT + 1)?,
        *run.get(FLAGS_AT + 2)?,
    ]);
    let count = u32::from_be_bytes([
        *run.get(COUNT_AT)?,
        *run.get(COUNT_AT + 1)?,
        *run.get(COUNT_AT + 2)?,
        *run.get(COUNT_AT + 3)?,
    ]);
    let mut at = HEADER_LEN;
    if flags & TRUN_DATA_OFFSET_PRESENT != 0 {
        at = at.checked_add(WORD)?;
    }
    if flags & TRUN_FIRST_SAMPLE_FLAGS_PRESENT != 0 {
        at = at.checked_add(WORD)?;
    }
    let has_duration = flags & TRUN_SAMPLE_DURATION_PRESENT != 0;
    let has_size = flags & TRUN_SAMPLE_SIZE_PRESENT != 0;
    let has_flags = flags & TRUN_SAMPLE_FLAGS_PRESENT != 0;
    let has_offset = flags & TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT != 0;
    let entry = WORD
        * (usize::from(has_duration)
            + usize::from(has_size)
            + usize::from(has_flags)
            + usize::from(has_offset));
    if entry == 0 {
        let step = i64::from(count).saturating_mul(default_duration);
        return Some((dts.saturating_add(step), Some(dts)));
    }
    let mut low: Option<i64> = None;
    let mut dts = dts;
    for _ in 0..count {
        let mut field = at;
        let read_word = |at: usize| -> Option<i64> {
            Some(i64::from(u32::from_be_bytes(
                run.get(at..at + WORD)?.try_into().ok()?,
            )))
        };
        let duration = if has_duration {
            let v = read_word(field)?;
            field += WORD;
            v
        } else {
            default_duration
        };
        if has_size {
            field += WORD;
        }
        if has_flags {
            field += WORD;
        }
        let offset = if has_offset {
            let bytes: [u8; WORD] = run.get(field..field + WORD)?.try_into().ok()?;
            if version == 0 {
                i64::from(u32::from_be_bytes(bytes))
            } else {
                i64::from(i32::from_be_bytes(bytes))
            }
        } else {
            0
        };
        let presentation = dts.saturating_add(offset);
        low = Some(low.map_or(presentation, |at| at.min(presentation)));
        dts = dts.saturating_add(duration);
        at += entry;
    }
    Some((dts, low))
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
    let events = segment_event_boxes_of(trunk, seq, &segment);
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

    /// A 90 kHz video track, so the trunk knows the track the boxes are
    /// stamped on.
    fn video_track() -> transmux::TrackSpec {
        transmux::TrackSpec::new(
            broadcast_core::ids::TrackId::new(1),
            Timescale::try_new(90_000).expect("non-zero timescale"),
            transmux::CodecConfig::Vp9 {
                config: isobmff::vp9::Vp9ConfigurationBox {
                    version: 1,
                    flags: 0,
                    profile: 0,
                    level: 0,
                    bit_depth: 8,
                    chroma_subsampling: 0,
                    video_full_range_flag: false,
                    colour_primaries: 1,
                    transfer_characteristics: 1,
                    matrix_coefficients: 1,
                    codec_initialization_data: Vec::new(),
                    trailing: Vec::new(),
                },
                width: 64,
                height: 64,
            },
        )
    }

    /// A trunk holding segment 1, which starts at `start` on the trunk's
    /// timeline, with a 90 kHz video track, and its sample/event writer.
    fn trunk_with_segment(
        start: std::time::Duration,
    ) -> (Arc<Trunk>, media_plane::trunk::TrunkWriter) {
        let trunk = trunk_with_event_capacity(4);
        let writer = trunk.writer().expect("the sample/event writer");
        writer.set_tracks(vec![video_track()]);
        trunk
            .segment_writer()
            .expect("the segment writer")
            .publish_segment(media_plane::trunk::SegmentEntry::new(
                Bytes::from_static(b"segment"),
                SegmentSeq::new(1),
                std::time::Duration::from_secs(1),
                broadcast_core::stage::Instant::from_nanos(
                    u64::try_from(start.as_nanos()).expect("fits"),
                ),
                false,
            ))
            .expect("the first segment publishes");
        (trunk, writer)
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
        let (trunk, writer) = trunk_with_segment(std::time::Duration::from_secs(1));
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
        let (trunk, writer) = trunk_with_segment(std::time::Duration::from_secs(1));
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
