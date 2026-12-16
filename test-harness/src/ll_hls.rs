//! LL-HLS output invariants every suite that produces Partial Segments checks
//! the same way: each part lasts no longer than the Part Target Duration
//! (RFC 8216bis section 4.4.4.9), and a Parent Segment and its parts carry the
//! same media (section 3.2), so the parts' durations add up to the segment's
//! `EXTINF` and the segment's bytes are its parts' bytes
//! (`private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`,
//! `private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`
//! section 8).

use core::time::Duration;
use std::collections::BTreeMap;

use transmux::ll_hls::{PartInfo, SegmentInfo};

/// Seconds a rendered duration may differ from the sum of rendered part
/// durations, per part: the decimal text of each one is rounded.
const RENDERED_SLACK_PER_PART_SECS: f64 = 1e-6;

/// Assert the segmenter's own parts and segments obey the invariants: every
/// part lasts at most `part_target`, the parts of each segment add up to its
/// duration (each part is rounded to the nanosecond separately, so the sum may
/// differ by one nanosecond per part), the segment lists as many parts as it
/// has, and its bytes are their exact concatenation.
pub fn assert_parts_fit(
    what: &str,
    parts: &[PartInfo],
    segments: &[SegmentInfo],
    part_target: Duration,
) {
    let mut by_segment: BTreeMap<u32, Vec<&PartInfo>> = BTreeMap::new();
    for part in parts {
        assert!(
            part.duration <= part_target,
            "{what}: part {}.{} lasts {:?}, over the part target {part_target:?}",
            part.segment_seq,
            part.part_index.value(),
            part.duration
        );
        by_segment.entry(part.segment_seq).or_default().push(part);
    }
    for segment in segments {
        let listed = by_segment.remove(&segment.segment_seq).unwrap_or_default();
        assert_eq!(
            listed.len(),
            segment.part_count as usize,
            "{what}: segment {} counts {} parts, {} were emitted",
            segment.segment_seq,
            segment.part_count,
            listed.len()
        );
        if listed.is_empty() {
            continue;
        }
        let sum: Duration = listed.iter().map(|part| part.duration).sum();
        let slack = Duration::from_nanos(listed.len() as u64);
        assert!(
            sum.abs_diff(segment.duration) <= slack,
            "{what}: segment {} states {:?}, its parts add up to {sum:?} ({:?})",
            segment.segment_seq,
            segment.duration,
            listed.iter().map(|part| part.duration).collect::<Vec<_>>()
        );
        let concat: Vec<u8> = listed
            .iter()
            .flat_map(|part| part.bytes.iter().copied())
            .collect();
        assert!(
            concat == segment.bytes,
            "{what}: segment {} is not the concatenation of its parts",
            segment.segment_seq
        );
    }
}

/// Assert a rendered LL-HLS media playlist obeys the invariants: every
/// `EXT-X-PART` (closed or open segment) lasts at most `PART-TARGET`, and the
/// parts listed before an `EXTINF` add up to it within the rounding of the
/// decimal text. Returns how many parts were checked, so a caller can insist
/// the playlist listed some.
pub fn assert_playlist_parts_fit(what: &str, playlist: &str) -> usize {
    check_playlist(what, playlist, None)
}

/// [`assert_playlist_parts_fit`] for a stream whose reorder groups are longer
/// than its `PART-TARGET`: no part can then end inside a group, so the
/// segmenter cuts at the group boundary and reports the part as
/// `PART_TARGET_UNFIT`. A part may last up to `longest_part`, never more,
/// and the parts must still add up to every `EXTINF`.
pub fn assert_playlist_parts_fit_within(
    what: &str,
    playlist: &str,
    longest_part: Duration,
) -> usize {
    check_playlist(what, playlist, Some(longest_part))
}

fn check_playlist(what: &str, playlist: &str, longest_part: Option<Duration>) -> usize {
    let parsed = broadcast_hls::MediaPlaylist::parse(playlist, &crate::limits::hls())
        .unwrap_or_else(|e| panic!("{what}: playlist parses: {e}\n{playlist}"));
    let part_target = parsed
        .low_latency
        .as_ref()
        .and_then(|ll| ll.part_target)
        .unwrap_or_else(|| panic!("{what}: playlist states a PART-TARGET\n{playlist}"))
        .get();
    let ceiling = longest_part.map_or(part_target, |longest| {
        longest.as_secs_f64().max(part_target)
    });
    let fits = |part: &broadcast_hls::PartSpec| {
        assert!(
            part.duration.get() <= ceiling,
            "{what}: part {} lasts {} s, over {ceiling} s (PART-TARGET {part_target} s)\n{playlist}",
            part.uri,
            part.duration.get()
        );
    };
    let mut checked = 0;
    for segment in &parsed.segments {
        if segment.parts.is_empty() {
            continue;
        }
        segment.parts.iter().for_each(fits);
        checked += segment.parts.len();
        let sum: f64 = segment.parts.iter().map(|part| part.duration.get()).sum();
        let slack = RENDERED_SLACK_PER_PART_SECS * (segment.parts.len() + 1) as f64;
        assert!(
            (sum - segment.duration.get()).abs() <= slack,
            "{what}: segment {} states EXTINF {} s, its parts add up to {sum} s\n{playlist}",
            segment.uri,
            segment.duration.get()
        );
    }
    if let Some(open) = &parsed.open_segment {
        open.parts.iter().for_each(fits);
        checked += open.parts.len();
    }
    checked
}
