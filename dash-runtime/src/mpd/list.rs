//! Linked Period resolution for `MPD@type="list"` (ISO/IEC 23009-1 5.3.2.6).
//!
//! The imported MPD must obey the single-period constraints (8.15). On
//! failure the Linked Period becomes a regular Period (5.3.2.6.3 step 2);
//! a Period with no content is then dropped by the normal selection path.

use std::time::Duration;

use broadcast_dash::{BaseUrl, Descriptor, Mpd, Period, PresentationType};
use url::Url;

/// Whether `mpd` may be imported into a Linked Period.
#[must_use]
pub fn importable(mpd: &Mpd) -> bool {
    mpd.kind == PresentationType::Static
        && mpd.periods.len() == 1
        && mpd.periods[0].xlink.is_none()
        && mpd.periods[0].imported_mpd.is_none()
        && mpd
            .essential_properties
            .iter()
            .all(broadcast_dash::descriptors::essential_understood)
        && mpd.availability_end_time.is_none()
}

fn absolute_bases(mpd: &Mpd, period: &Period, document: &Url) -> Vec<BaseUrl> {
    let chain = |base: &str| -> String {
        let mpd_base = mpd.base_urls.first().map(|b| b.url.as_str());
        let absolute = mpd_base
            .and_then(|root| Url::parse(root).ok())
            .and_then(|root| root.join(base).ok())
            .or_else(|| document.join(base).ok())
            .unwrap_or_else(|| document.clone());
        absolute.to_string()
    };
    let bases = if period.base_urls.is_empty() {
        &mpd.base_urls
    } else {
        &period.base_urls
    };
    if bases.is_empty() {
        let mut root = BaseUrl::default();
        root.url = document.to_string();
        return vec![root];
    }
    bases
        .iter()
        .map(|base| {
            let mut absolute = base.clone();
            absolute.url = chain(&base.url);
            absolute
        })
        .collect()
}

fn descriptor_key(d: &Descriptor) -> (String, Option<String>) {
    (d.scheme_id_uri.clone(), d.value.clone())
}

fn merge_descriptors(base: &mut Vec<Descriptor>, imported: &[Descriptor]) {
    for descriptor in imported {
        let key = descriptor_key(descriptor);
        if let Some(slot) = base.iter_mut().find(|d| descriptor_key(d) == key) {
            *slot = descriptor.clone();
        } else {
            base.push(descriptor.clone());
        }
    }
}

fn event_key(e: &broadcast_dash::EventStream) -> (String, Option<String>) {
    (e.scheme_id_uri.clone(), e.value.clone())
}

/// Merge an imported MPD into the Linked Period at `period` (5.3.2.6.3).
/// The caller has already checked [`importable`]. The merge is applied to a
/// clone and committed only when the resulting Period is valid (step 5).
pub fn merge(target: &mut Mpd, period: usize, imported: &Mpd, document: &Url) -> bool {
    let Some(source) = imported.periods.first() else {
        return false;
    };
    let Some(linked) = target.periods.get(period) else {
        return false;
    };
    let mut merged = linked.clone();
    let id = merged.id.clone();
    let start = merged.start;
    let duration = merged.duration;
    let merged_duration = match (duration, source.duration) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    };
    let bases = absolute_bases(imported, source, document);

    // 3b: everything on the Linked Period is removed except these fields.
    merged.bitstream_switching = source.bitstream_switching;
    merged.base_urls = bases;
    merged.segment = source.segment.clone();
    merged.adaptation_sets = source.adaptation_sets.clone();
    merged.event_streams = source.event_streams.clone();
    merged.request_params = source.request_params.clone();
    merged.asset_identifier = source.asset_identifier.clone();
    merged.preselections = source.preselections.clone();
    // 3c: imported elements replace equivalent Linked Period elements.
    for event in &source.event_streams {
        let key = event_key(event);
        if let Some(slot) = merged
            .event_streams
            .iter_mut()
            .find(|e| event_key(e) == key)
        {
            *slot = event.clone();
        } else {
            merged.event_streams.push(event.clone());
        }
    }
    for service in &source.service_descriptions {
        let key = service.id;
        let slot = merged.service_descriptions.iter_mut().find(|s| s.id == key);
        if let Some(slot) = slot {
            *slot = service.clone();
        } else {
            merged.service_descriptions.push(service.clone());
        }
    }
    merge_descriptors(
        &mut merged.supplemental_properties,
        &source.supplemental_properties,
    );
    merge_descriptors(
        &mut merged.essential_properties,
        &source.essential_properties,
    );
    merged.imported_mpd = None;
    merged.id = id;
    merged.start = start;
    merged.duration = merged_duration;
    merged.min_buffer_time = imported.min_buffer_time;
    for profile in &imported.profiles {
        if !target.profiles.contains(profile) {
            target.profiles.push(profile.clone());
        }
    }
    if merged.adaptation_sets.is_empty() {
        return false;
    }
    target.periods[period] = merged;
    true
}

/// A Linked Period's `@earliestResolutionTimeOffset` is not a finite,
/// non-negative number of seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid earliestResolutionTimeOffset")]
#[non_exhaustive]
pub struct InvalidResolutionOffset;

/// The resolution time of a Linked Period: `PeriodStart` minus the caller's
/// `@earliestResolutionTimeOffset` (default 60 s per the schema).
pub fn earliest_resolution(period: &Period) -> Result<Duration, InvalidResolutionOffset> {
    let offset = period
        .imported_mpd
        .as_ref()
        .and_then(|i| i.earliest_resolution_time_offset)
        .unwrap_or(DEFAULT_EARLIEST_RESOLUTION_SECONDS);
    if !offset.is_finite() || offset < 0.0 {
        return Err(InvalidResolutionOffset);
    }
    let offset = Duration::try_from_secs_f64(offset).map_err(|_| InvalidResolutionOffset)?;
    Ok(period.start.unwrap_or_default().saturating_sub(offset))
}

/// The schema's default `@earliestResolutionTimeOffset` (5.3.2.6.2).
const DEFAULT_EARLIEST_RESOLUTION_SECONDS: f64 = 60.0;
