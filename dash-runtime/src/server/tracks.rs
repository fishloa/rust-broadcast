//! The tracks of one Period: an `AdaptationSet` for each audio and video track
//! of a multiplexed program, or the one `Representation` of a program with one.

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
use broadcast_dash::{AdaptationSet, Mpd};
use transmux::TrackSpec;

use super::{
    DEFAULT_REPRESENTATION_TRACK, DashServing, Described, DurationError, MpdRequest, PeriodAnchor,
    PeriodPlan, TrackRates, render_representation, select_representable_track,
    track_is_representable,
};

const REPRESENTATION_ID: &str = "$RepresentationID$";

/// The prefix of the names that serve one track of a multiplexed resource.
const TRACK_PREFIX: &str = "track-$RepresentationID$-";

/// [`DEFAULT_REPRESENTATION_TRACK`] as the multiplexed resource names carry it.
const MULTIPLEXED_TRACK: &str = "1";

/// `@selectionPriority` above the 1 of a set without one (ISO/IEC 23009-1
/// §5.3.7.2).
const PREFERRED: u32 = 2;

pub(super) fn render_period(
    request: &MpdRequest<'_>,
    plan: &PeriodPlan<'_>,
    rates: &TrackRates,
) -> Result<Option<Mpd>, DurationError> {
    let PeriodPlan { anchor, specs, .. } = plan;
    let separate = if request.serving.is_some_and(DashServing::serves_tracks) {
        separate_tracks(specs)
    } else {
        Vec::new()
    };
    if separate.is_empty() {
        let Some(mut spec) = select_representable_track(specs) else {
            return Ok(None);
        };
        let source_track = spec.track_id;
        let presentation_time_offset = presentation_time_offsets(anchor, &[&spec])[0];
        spec.track_id = TrackId::new(DEFAULT_REPRESENTATION_TRACK);
        let described = Described {
            spec,
            source_track,
            prefix: "",
            file_track: REPRESENTATION_ID,
            bits_per_second: rates.whole(),
            presentation_time_offset,
        };
        return render_representation(request, plan, &described);
    }
    let offsets = presentation_time_offsets(anchor, &separate);
    let mut all: Option<Mpd> = None;
    for (id, (spec, presentation_time_offset)) in (0u64..).zip(separate.into_iter().zip(offsets)) {
        let described = Described {
            spec: spec.clone(),
            source_track: spec.track_id,
            prefix: TRACK_PREFIX,
            file_track: MULTIPLEXED_TRACK,
            bits_per_second: rates.track(spec.track_id),
            presentation_time_offset,
        };
        let Some(mut one) = render_representation(request, plan, &described)? else {
            continue;
        };
        for set in one.periods.iter_mut().flat_map(|p| &mut p.adaptation_sets) {
            set.id = Some(id);
        }
        match &mut all {
            None => all = Some(one),
            Some(all) => {
                all.suggested_presentation_delay = all
                    .suggested_presentation_delay
                    .max(one.suggested_presentation_delay);
                all.periods[0]
                    .adaptation_sets
                    .extend(one.periods.into_iter().flat_map(|p| p.adaptation_sets));
            }
        }
    }
    if let Some(all) = all.as_mut().and_then(|mpd| mpd.periods.first_mut()) {
        prefer_the_first_of_each_kind(&mut all.adaptation_sets);
    }
    Ok(all)
}

/// `@presentationTimeOffset` of each of `specs`, in its own timescale: the
/// media time at which the Period's first segment starts, which the segmenter
/// states and each track states in its own ticks, so a track that starts
/// earlier or later than another still presents where its own media says
/// (§5.3.9.4.4).
fn presentation_time_offsets(anchor: &PeriodAnchor, specs: &[&TrackSpec]) -> Vec<Option<u64>> {
    eprintln!(
        "DEBUG pto: number={} position_ns={} media_start_ns={:?} tracks={:?}",
        anchor.first.number,
        anchor.first.position_ns,
        anchor.first.media_start_ns,
        anchor
            .first
            .tracks
            .iter()
            .map(|(t, s)| (t.value(), s.start))
            .collect::<Vec<_>>()
    );
    match anchor.first.media_start_ns {
        Some(media_start_ns) => specs
            .iter()
            .map(|spec| {
                Some(rescale_u64(
                    media_start_ns,
                    Timescale::NANOS,
                    spec.timescale,
                    Rounding::Nearest,
                ))
            })
            .collect(),
        None => earliest_track_offsets(anchor, specs),
    }
}

/// `@presentationTimeOffset` of each of `specs`, in its own timescale, when
/// the segmenter did not state the media time: the earliest media time any of
/// them started at in the Period's first segment, so that a track that started
/// later presents later than the Period start (§5.3.9.4.4). `None` when no
/// track has a sample there.
fn earliest_track_offsets(anchor: &PeriodAnchor, specs: &[&TrackSpec]) -> Vec<Option<u64>> {
    let starts: Vec<Option<(u64, u32)>> = specs
        .iter()
        .map(|spec| {
            anchor
                .first
                .tracks
                .iter()
                .find(|(track, _)| *track == spec.track_id)
                .map(|(_, span)| (span.start, spec.timescale.get()))
        })
        .collect();
    let earliest = starts
        .iter()
        .flatten()
        .min_by(|(a, a_scale), (b, b_scale)| {
            (u128::from(*a) * u128::from(*b_scale)).cmp(&(u128::from(*b) * u128::from(*a_scale)))
        });
    specs
        .iter()
        .map(|spec| {
            let (start, scale) = earliest?;
            let ticks = u128::from(*start) * u128::from(spec.timescale.get()) / u128::from(*scale);
            u64::try_from(ticks).ok()
        })
        .collect()
}

/// A player that has to choose among several audio (or video) tracks takes the
/// source's first, not the one whose rate happens to be highest.
fn prefer_the_first_of_each_kind(sets: &mut [AdaptationSet]) {
    for kind in ["video", "audio"] {
        let mut same = sets
            .iter_mut()
            .filter(|set| set.content_type.as_deref() == Some(kind));
        if let (Some(first), Some(_)) = (same.next(), same.next()) {
            first.selection_priority = Some(PREFERRED);
        }
    }
}

/// The tracks a player is offered one by one, video first: empty for a program
/// whose segments hold one track, which are served as they are.
fn separate_tracks(specs: &[TrackSpec]) -> Vec<&TrackSpec> {
    let carried: Vec<&TrackSpec> = specs
        .iter()
        .filter(|spec| spec.config.is_muxable_in_bmff())
        .collect();
    if carried.len() <= 1 {
        return Vec::new();
    }
    let video = carried.iter().filter(|spec| spec.config.is_video());
    let audio = carried.iter().filter(|spec| spec.config.is_audio());
    video
        .chain(audio)
        .copied()
        .filter(|spec| track_is_representable(spec))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::SegmentPlace;
    use std::sync::Arc;
    use transmux::pipeline::{FragmentTrackData, Sample, build_media_segment};

    const VIDEO_SCALE: u32 = 90_000;
    const AUDIO_SCALE: u32 = 48_000;
    const POSITION_NS: u64 = 4_033_333_333;
    const MEDIA_START_NS: u64 = 966_666_667;
    const EARLY_NS: u64 = 20_000_000;

    fn spec(track_id: u32, scale: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(track_id),
            Timescale::try_new(scale).expect("timescale"),
            transmux::CodecConfig::Data {
                identity: transmux::ir::DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: transmux::ir::DataCarriage::Pes,
                },
            },
        )
    }

    fn ticks(nanos: u64, scale: Timescale) -> u64 {
        rescale_u64(nanos, Timescale::NANOS, scale, Rounding::Nearest)
    }

    fn sample(at: i64, lasts: i64) -> Sample {
        Sample::new(
            vec![7u8; 8],
            Some(at),
            Some(at),
            Some(u32::try_from(lasts).expect("fits")),
            true,
        )
        .expect("sample")
    }

    fn anchor_of(video: &TrackSpec, audio: &TrackSpec, media_start_ns: u64) -> PeriodAnchor {
        let video_at = i64::try_from(ticks(media_start_ns, video.timescale)).expect("fits");
        let audio_at =
            i64::try_from(ticks(media_start_ns - EARLY_NS, audio.timescale)).expect("fits");
        let video_sample = sample(video_at, i64::from(VIDEO_SCALE));
        let audio_sample = sample(audio_at, i64::from(AUDIO_SCALE));
        let bytes = build_media_segment(
            1,
            &[
                FragmentTrackData::new(video.track_id, video_at as u64, &[video_sample]),
                FragmentTrackData::new(audio.track_id, audio_at as u64, &[audio_sample]),
            ],
        )
        .expect("segment");
        let spans = isobmff::track_select::segment_track_spans(
            &bytes,
            &isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        )
        .expect("spans");
        PeriodAnchor {
            ordinal: 0,
            first: SegmentPlace {
                number: 1,
                position_ns: POSITION_NS,
                media_start_ns: Some(media_start_ns),
                tracks: Arc::from(spans),
            },
            connected_to: None,
            asset: None,
        }
    }

    #[test]
    fn the_offset_is_the_stated_media_start_when_sound_starts_before_the_picture() {
        let video = spec(1, VIDEO_SCALE);
        let audio = spec(2, AUDIO_SCALE);
        let anchor = anchor_of(&video, &audio, POSITION_NS);
        let earliest = anchor
            .first
            .tracks
            .iter()
            .min_by_key(|(_, span)| span.start)
            .expect("a track");
        assert_eq!(
            earliest.0, audio.track_id,
            "the sound starts before the picture"
        );
        let offsets = presentation_time_offsets(&anchor, &[&video, &audio]);
        assert_eq!(
            offsets,
            vec![
                Some(ticks(POSITION_NS, video.timescale)),
                Some(ticks(POSITION_NS, audio.timescale)),
            ]
        );
        assert_ne!(
            offsets,
            earliest_track_offsets(&anchor, &[&video, &audio]),
            "the earliest-track rule would state the sound's earlier start"
        );
    }

    #[test]
    fn the_offset_is_the_media_start_when_it_is_not_the_position() {
        let video = spec(1, VIDEO_SCALE);
        let audio = spec(2, AUDIO_SCALE);
        let anchor = anchor_of(&video, &audio, MEDIA_START_NS);
        assert_ne!(
            anchor.first.media_start_ns,
            Some(anchor.first.position_ns),
            "the media clock starts apart from the programme's timeline"
        );
        let offsets = presentation_time_offsets(&anchor, &[&video, &audio]);
        assert_eq!(
            offsets,
            vec![
                Some(ticks(MEDIA_START_NS, video.timescale)),
                Some(ticks(MEDIA_START_NS, audio.timescale)),
            ]
        );
    }
}
