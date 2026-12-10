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
        && (mpd.profiles.is_empty()
            || mpd
                .profiles
                .iter()
                .any(|p| p.contains("single-period") || p.contains(":sps:")))
}

fn descriptor_key(d: &Descriptor) -> (String, String) {
    (d.scheme_id_uri.clone(), d.value.clone().unwrap_or_default())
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

fn absolute_bases(mpd: &Mpd, period: &Period, document: &Url) -> Vec<BaseUrl> {
    let bases = if period.base_urls.is_empty() {
        &mpd.base_urls
    } else {
        &period.base_urls
    };
    bases
        .iter()
        .map(|base| {
            let mut absolute = base.clone();
            if let Ok(resolved) = document.join(&base.url) {
                absolute.url = resolved.to_string();
            }
            absolute
        })
        .collect()
}

/// Merge an imported MPD into the Linked Period at `period` (5.3.2.6.3).
///
/// The caller has already checked [`importable`]. `false` means the resulting
/// MPD would be invalid and the merge is reverted by the caller.
pub fn merge(target: &mut Mpd, period: usize, imported: &Mpd, document: &Url) -> bool {
    let Some(source) = imported.periods.first() else {
        return false;
    };
    let Some(linked) = target.periods.get_mut(period) else {
        return false;
    };
    let id = linked.id.clone();
    let start = linked.start;
    let duration = linked.duration;
    let imported_duration = source.duration;
    let merged_duration = match (duration, imported_duration) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    };
    let bases = absolute_bases(imported, source, document);
    let mut service_descriptions = source.service_descriptions.clone();
    let mut supplemental = linked.supplemental_properties.clone();
    merge_descriptors(&mut supplemental, &source.supplemental_properties);
    let mut essential = linked.essential_properties.clone();
    merge_descriptors(&mut essential, &source.essential_properties);

    linked.id = id;
    linked.start = start;
    linked.duration = merged_duration;
    linked.min_buffer_time = imported.min_buffer_time;
    linked.base_urls = bases;
    linked.adaptation_sets = source.adaptation_sets.clone();
    linked.event_streams = source.event_streams.clone();
    linked
        .service_descriptions
        .append(&mut service_descriptions);
    linked.supplemental_properties = supplemental;
    linked.essential_properties = essential;
    linked.request_params = source.request_params.clone();
    linked.imported_mpd = None;
    for profile in &imported.profiles {
        if !target.profiles.contains(profile) {
            target.profiles.push(profile.clone());
        }
    }
    !linked.adaptation_sets.is_empty()
}

/// The resolution time of a Linked Period: `PeriodStart` minus the caller's
/// `@earliestResolutionTimeOffset` (default 60 s per the schema).
pub fn earliest_resolution(period: &Period) -> Result<Duration, ()> {
    let offset = period
        .imported_mpd
        .as_ref()
        .and_then(|i| i.earliest_resolution_time_offset)
        .unwrap_or(DEFAULT_EARLIEST_RESOLUTION_SECONDS);
    if !offset.is_finite() || offset < 0.0 {
        return Err(());
    }
    let offset = Duration::try_from_secs_f64(offset).map_err(|_| ())?;
    Ok(period.start.unwrap_or_default().saturating_sub(offset))
}

/// The schema's default `@earliestResolutionTimeOffset` (5.3.2.6.2).
const DEFAULT_EARLIEST_RESOLUTION_SECONDS: f64 = 60.0;
