//! The tracks of one Period: an `AdaptationSet` for each audio and video track
//! of a multiplexed program, or the one `Representation` of a program with one.

use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use broadcast_dash::{AdaptationSet, Mpd};
use transmux::TrackSpec;

use super::{
    DEFAULT_REPRESENTATION_TRACK, DashWindowSegment, Described, DurationError, PeriodDocument,
    TrackRates, render_representation, select_representable_track, track_is_representable,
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
    window: &[DashWindowSegment],
    specs: &[TrackSpec],
    rates: &TrackRates,
    period: PeriodDocument,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    let separate = if period.serves_tracks {
        separate_tracks(specs)
    } else {
        Vec::new()
    };
    let Some((first, others)) = separate.split_first() else {
        let Some(mut spec) = select_representable_track(specs) else {
            return Ok(None);
        };
        spec.track_id = TrackId::new(DEFAULT_REPRESENTATION_TRACK);
        let described = Described {
            spec,
            prefix: "",
            file_track: REPRESENTATION_ID,
            bits_per_second: rates.whole(),
        };
        return render_representation(window, &described, period, limits);
    };
    let render = |spec: &TrackSpec| {
        let described = Described {
            spec: spec.clone(),
            prefix: TRACK_PREFIX,
            file_track: MULTIPLEXED_TRACK,
            bits_per_second: rates.track(spec.track_id),
        };
        render_representation(window, &described, period, limits)
    };
    let Some(xml) = render(first)? else {
        return Ok(None);
    };
    let Ok(mut mpd) = Mpd::parse_with(xml.as_bytes(), limits) else {
        return Ok(None);
    };
    let Some(all) = mpd.periods.first_mut() else {
        return Ok(None);
    };
    for spec in others {
        let Some(xml) = render(spec)? else {
            continue;
        };
        let Ok(one) = Mpd::parse_with(xml.as_bytes(), limits) else {
            continue;
        };
        all.adaptation_sets
            .extend(one.periods.into_iter().flat_map(|p| p.adaptation_sets));
    }
    for (id, set) in (0u64..).zip(&mut all.adaptation_sets) {
        set.id = Some(id);
    }
    prefer_the_first_of_each_kind(&mut all.adaptation_sets);
    Ok(mpd.to_xml().ok())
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
