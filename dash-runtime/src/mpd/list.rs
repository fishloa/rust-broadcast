//! Linked Period resolution for `MPD@type="list"` (ISO/IEC 23009-1 5.3.2.6).
//!
//! The imported MPD must obey the single-period constraints (8.15). On
//! failure the Linked Period becomes a regular Period (5.3.2.6.3 step 2);
//! a Period with no content is then dropped by the normal selection path.

use std::time::Duration;

use broadcast_dash::{BaseUrl, Descriptor, Mpd, Period, PresentationType};
use url::Url;

use super::urls::{combinations, is_absolute};

/// [`importable_at`] for a caller that does not know the time.
#[must_use]
pub fn importable(mpd: &Mpd) -> bool {
    importable_at(mpd, None)
}

/// Whether `mpd` may be imported into a Linked Period at `now`: one whose
/// `@availabilityEndTime` has passed may not (5.3.2.6.3 step 1c). While the
/// time is not known it is not taken to have passed.
#[must_use]
pub fn importable_at(mpd: &Mpd, now: Option<jiff::Timestamp>) -> bool {
    mpd.kind == PresentationType::Static
        && mpd.periods.len() == 1
        && mpd.periods[0].xlink.is_none()
        && mpd.periods[0].imported_mpd.is_none()
        && mpd
            .essential_properties
            .iter()
            .all(broadcast_dash::descriptors::essential_understood)
        && !mpd
            .availability_end_time
            .zip(now)
            .is_some_and(|(end, now)| end < now)
}

/// 5.3.2.6.3 step 3e: the imported MPD's MPD-level and Period-level
/// BaseURLs resolved against the imported MPD's own URL (5.6), as absolute
/// Period BaseURLs. Every alternative of both levels stays one, up to as many
/// as the document lists, which a hostile document cannot multiply.
fn absolute_bases(mpd: &Mpd, period: &Period, document: &Url) -> Vec<BaseUrl> {
    let mut own = BaseUrl::default();
    own.url = document.to_string();
    let roots: Vec<(Url, &BaseUrl)> = if mpd.base_urls.is_empty() {
        vec![(document.clone(), &own)]
    } else {
        mpd.base_urls
            .iter()
            .filter_map(|b| Some((document.join(&b.url).ok()?, b)))
            .collect()
    };
    let at = |base: &BaseUrl, url: Url| {
        let mut out = base.clone();
        out.url = url.to_string();
        out
    };
    if period.base_urls.is_empty() {
        return roots.iter().map(|(url, b)| at(b, url.clone())).collect();
    }
    let locations: Vec<Option<&str>> = roots
        .iter()
        .map(|(_, root)| root.service_location.as_deref())
        .collect();
    let bases: Vec<&BaseUrl> = period.base_urls.iter().collect();
    combinations(&locations, &bases, mpd.base_urls.len() + bases.len())
        .into_iter()
        .filter_map(|(root, base)| {
            let ((url, root), base) = (&roots[root], bases[base]);
            let mut out = at(base, url.join(&base.url).ok()?);
            if !is_absolute(base) && !mpd.base_urls.is_empty() {
                out.service_location = root
                    .service_location
                    .clone()
                    .or_else(|| base.service_location.clone());
                out.priority = root.priority;
                out.weight = root.weight;
                out.availability_time_offset =
                    match (root.availability_time_offset, base.availability_time_offset) {
                        (Some(above), Some(own)) => Some(above + own),
                        (above, own) => above.or(own),
                    };
            }
            Some(out)
        })
        .collect()
}

fn descriptor_key(d: &Descriptor) -> (&str, Option<&str>) {
    (d.scheme_id_uri.as_str(), d.value.as_deref())
}

/// Step 3c: an imported element replaces its equivalent in place; the others
/// are appended in document order.
fn override_by<T: Clone, K: PartialEq>(base: &mut Vec<T>, imported: &[T], key: impl Fn(&T) -> K) {
    for item in imported {
        let k = key(item);
        match base.iter_mut().find(|b| key(b) == k) {
            Some(slot) => *slot = item.clone(),
            None => base.push(item.clone()),
        }
    }
}

/// Merge an imported MPD into the Linked Period at `period` (5.3.2.6.3
/// step 3). The caller has already checked [`importable`]. The Linked
/// Period keeps only what step 3b lists; everything else comes from the
/// imported Period. Nothing in `target` changes unless the merged Period is
/// valid (step 5), in which case `true` is returned.
pub fn merge(target: &mut Mpd, period: usize, imported: &Mpd, document: &Url) -> bool {
    let (Some(source), Some(linked)) = (imported.periods.first(), target.periods.get(period))
    else {
        return false;
    };
    let mut merged = source.clone();
    merged.id = linked.id.clone().or_else(|| source.id.clone());
    merged.start = linked.start.or(source.start);
    merged.duration = match (linked.duration, source.duration) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    };
    merged.min_buffer_time = imported.min_buffer_time;
    merged.base_urls = absolute_bases(imported, source, document);
    merged.xlink = None;
    merged.imported_mpd = None;

    merged.service_descriptions = linked.service_descriptions.clone();
    override_by(
        &mut merged.service_descriptions,
        &source.service_descriptions,
        |s| s.id,
    );
    let mut supplemental = source.supplemental_properties.clone();
    supplemental.extend(imported.supplemental_properties.iter().cloned());
    merged.supplemental_properties = linked.supplemental_properties.clone();
    override_by(&mut merged.supplemental_properties, &supplemental, |d| {
        let (scheme, value) = descriptor_key(d);
        (scheme.to_owned(), value.map(str::to_owned))
    });
    merged.essential_properties = linked.essential_properties.clone();
    override_by(
        &mut merged.essential_properties,
        &source.essential_properties,
        |d| {
            let (scheme, value) = descriptor_key(d);
            (scheme.to_owned(), value.map(str::to_owned))
        },
    );
    merged.event_streams = linked.event_streams.clone();
    override_by(&mut merged.event_streams, &source.event_streams, |e| {
        (e.scheme_id_uri.clone(), e.value.clone())
    });
    merged.request_params = linked.request_params.clone();
    merged
        .request_params
        .extend(source.request_params.iter().cloned());

    if merged.adaptation_sets.is_empty() {
        return false;
    }
    target.periods[period] = merged;
    for profile in &imported.profiles {
        if !target.profiles.contains(profile) {
            target.profiles.push(profile.clone());
        }
    }
    true
}

/// The playhead position from which a Linked Period may be resolved:
/// `PeriodStart - @earliestResolutionTimeOffset` (Table 5, default 60 s per
/// the schema), never before the presentation start. `period_start` is the
/// PeriodStart derived by 5.3.2.1, which a Period without `@start` still
/// has. `INF` (a valid `xs:double`) and any offset past `PeriodStart`
/// resolve at once.
#[must_use]
pub fn earliest_resolution(period: &Period, period_start: Duration) -> Resolution {
    let offset = period
        .imported_mpd
        .as_ref()
        .and_then(|i| i.earliest_resolution_time_offset)
        .unwrap_or(DEFAULT_EARLIEST_RESOLUTION_SECONDS);
    if offset.is_nan() || offset < 0.0 {
        return Resolution {
            at: period_start,
            coerced: true,
        };
    }
    let offset = Duration::try_from_secs_f64(offset).unwrap_or(Duration::MAX);
    Resolution {
        at: period_start.saturating_sub(offset),
        coerced: false,
    }
}

/// When a Linked Period may be resolved, from [`earliest_resolution`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resolution {
    /// The smallest playhead position, from the presentation start.
    pub at: Duration,
    /// The offset was negative or NaN and was read as 0, so the Linked
    /// Period resolves at its PeriodStart: resolving after it would wait for
    /// a playhead that cannot pass an unresolved Period.
    pub coerced: bool,
}

/// The schema's default `@earliestResolutionTimeOffset` (5.3.2.6.2).
const DEFAULT_EARLIEST_RESOLUTION_SECONDS: f64 = 60.0;
