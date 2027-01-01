//! One track of a multiplexed resource: `track-{track_id}-{name}` serves the
//! ordinary resource `{name}` with only that track in it (issue #5276).
//!
//! A program's audio and video share one fMP4 segment, which is what an HLS
//! media playlist carries. A DASH `Representation` holds one track, so the MPD
//! names its tracks this way (`dash_runtime::server::DashServing::serves_tracks`)
//! and the track is taken out of the shared segment when it is asked for:
//! nothing is segmented or stored twice, and the segments that HLS, Smooth, the
//! archive and the pushes use are untouched.

use std::collections::VecDeque;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, rescale_u64};
use bytes::Bytes;
use hls_runtime::server::{ResourceFile, SEGMENT_PREFIX};
use isobmff::track_select::{init_for_track, segment_for_track, segment_track_spans};
use isobmff::writer::EmptyTrack;
use parking_lot::Mutex;
use transmux::{Container, TrackSpec};

use crate::defaults::TRACK_SEGMENTS_KEPT;

const TRACK_PREFIX: &str = "track-";

/// The track a resource name asks for, and the name of the resource it is in.
pub(crate) fn split_name(file: &str) -> (Option<TrackId>, &str) {
    let asked = file.strip_prefix(TRACK_PREFIX).and_then(|rest| {
        let (id, name) = rest.split_once('-')?;
        Some((TrackId::new(broadcast_net::canonical::decimal(id)?), name))
    });
    match asked {
        Some((track, name)) => (Some(track), name),
        None => (None, file),
    }
}

/// The last whole segments one track was taken out of, so viewers of the live
/// edge share one copy.
#[derive(Default)]
pub(crate) struct TrackSegments(Mutex<VecDeque<Kept>>);

struct Kept {
    track: TrackId,
    name: String,
    source: usize,
    bytes: Bytes,
}

impl TrackSegments {
    /// `resource`, which is what `name` names, with only `track` in it; `None`
    /// when it cannot be read or is the init segment of other tracks. A whole
    /// segment, whose tracks are `specs`, says so when it has no sample of the
    /// track: the MPD lists it.
    pub(crate) fn select(
        &self,
        track: TrackId,
        name: &str,
        resource: &Bytes,
        specs: &[TrackSpec],
    ) -> Option<Bytes> {
        let whole_segment = name.starts_with(SEGMENT_PREFIX);
        if whole_segment
            && let Some(kept) = self
                .0
                .lock()
                .iter()
                .find(|k| k.track == track && k.source == resource.len() && k.name == name)
        {
            return Some(kept.bytes.clone());
        }
        let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server);
        let selected = match ResourceFile::parse(name, Container::Fmp4)? {
            ResourceFile::Init(_) => init_for_track(resource, track, &limits),
            ResourceFile::Segment(_) => {
                let empty = empty_time(resource, track, specs, &limits);
                segment_for_track(resource, track, &limits, empty)
            }
            _ => segment_for_track(resource, track, &limits, None),
        };
        let bytes = match selected {
            Ok(bytes) => Bytes::from(bytes),
            Err(error) => {
                tracing::warn!(%track, name, %error, "one track of a segment cannot be served");
                return None;
            }
        };
        if whole_segment {
            let mut kept = self.0.lock();
            if kept.len() == TRACK_SEGMENTS_KEPT {
                kept.pop_front();
            }
            kept.push_back(Kept {
                track,
                name: name.to_owned(),
                source: resource.len(),
                bytes: bytes.clone(),
            });
        }
        Some(bytes)
    }
}

/// The time of `segment` by the first track that has media in it, when `track` has none.
fn empty_time(
    segment: &[u8],
    track: TrackId,
    specs: &[TrackSpec],
    limits: &isobmff::Limits,
) -> Option<EmptyTrack> {
    let scale_of = |id| Some(specs.iter().find(|spec| spec.track_id == id)?.timescale);
    let spans = segment_track_spans(segment, limits).ok()?;
    let mut with_media = spans.iter().filter(|(_, span)| span.bytes > 0);
    let (other, span) = with_media.clone().next()?;
    if with_media.any(|(id, _)| *id == track) {
        return None;
    }
    let (from, to) = (scale_of(*other)?, scale_of(track)?);
    let ticks = |at| rescale_u64(at, from, to, Rounding::Nearest);
    let lasting = u32::try_from(ticks(span.duration)).ok()?;
    Some(EmptyTrack::new(track, ticks(span.start), lasting))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_asks_for_a_track_or_for_the_whole() {
        let track = |id| Some(TrackId::new(id));
        assert_eq!(
            split_name("track-257-seg-1-4.m4s"),
            (track(257), "seg-1-4.m4s")
        );
        assert_eq!(
            split_name("track-2-init-1-9-3.mp4"),
            (track(2), "init-1-9-3.mp4")
        );
        assert_eq!(split_name("seg-1-4.m4s"), (None, "seg-1-4.m4s"));
        assert_eq!(
            split_name("track-02-seg-1-4.m4s"),
            (None, "track-02-seg-1-4.m4s")
        );
        assert_eq!(split_name("track-2"), (None, "track-2"));
    }
}
