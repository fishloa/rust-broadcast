//! The lazy Segment plan of one Representation within one Period.
//!
//! Formulas (all integer, `i128` microseconds; ticks via `@timescale`, which
//! defaults to 1):
//!
//! * `$Number$` with `@duration`: `MPDstart(n) = (n - startNumber) * d`,
//!   `n = startNumber + k - 1` (5.3.9.5.3; the printed `(kstart-1)` variant
//!   is a misprint settled by the real captures, DESIGN section 11 item 1).
//!   The last segment of a Period is `PeriodEnd - start` (A.3.3 case 1);
//!   `@endNumber` caps the count; neither `@duration` nor a timeline is one
//!   segment starting at 0 (A.3.3 case 3).
//! * Timeline: `$Time$` is the raw `S@t` (decision D3: the standard's three
//!   statements disagree when `@presentationTimeOffset != 0`); the
//!   Period-relative start is `(time - PTO) / timescale` (5.3.9.6.1).
//! * Availability (dynamic only): [`crate::timing::availability`].

use isobmff::timing::SegmentIndexBox;

use super::AddressError;
use super::base_index::{self, IndexedSegment};
use super::list;
use super::timeline::{
    Restart, TimelineIndex, partial_offset, partials_starting_before, sequence_k,
};
use crate::timing::availability::{
    init_available_from, segment_available_from_ticks, segment_available_until_ticks,
    ticks_to_micros,
};
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use broadcast_dash::inherit::{ListInfo, ResolvedMulti, SegmentInfo, TemplateInfo};
use broadcast_dash::template::{self, TemplateError, TemplateFault};
use broadcast_dash::{BaseInfo, ByteRangeSpec, UrlType};
use core::time::Duration;
use jiff::{SignedDuration, Timestamp};

const MICROS: i128 = 1_000_000;

/// Standby bound used when the segment count is unknown.
const UNBOUNDED_COUNT: u64 = u64::MAX / 2;

/// Divisor taking the midpoint of a bisection range.
const BISECTION_DIVISOR: u64 = 2;

fn times_u64(a: u64, b: u64) -> Result<u64, AddressError> {
    a.checked_mul(b).ok_or(AddressError::Overflow)
}

fn duration_micros(d: Duration) -> i128 {
    i128::from(d.as_secs()) * MICROS + i128::from(d.subsec_micros())
}

pub(crate) fn micros_to_signed(us: i128) -> SignedDuration {
    let fallback = if us < 0 {
        SignedDuration::MIN
    } else {
        SignedDuration::MAX
    };
    SignedDuration::try_from_micros_i128(us).unwrap_or(fallback)
}

fn micros_to_duration(us: i128) -> Duration {
    Duration::from_micros(u64::try_from(us.max(0)).unwrap_or(u64::MAX))
}

/// Unix microseconds as a `Timestamp`, saturated to the nearest representable
/// instant.
///
/// Availability arithmetic runs in `i128` (no input can wrap) and can land
/// past the `Timestamp` range (jiff's is roughly +/- 20 000 years from the
/// Unix epoch) for a hostile or nonsensical `MPDstart + MPDduration`. Dropping
/// such an instant to `None` would conflate "unrepresentably late" with
/// "no availability information" and stop the live edge at that segment, so
/// clamp instead: an instant past the range is "later than any clock we can
/// see", an instant before it is "long past".
fn micros_to_timestamp(us: i128) -> Timestamp {
    let clamped = us.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    let Ok(us) = i64::try_from(clamped) else {
        return Timestamp::MAX;
    };
    Timestamp::from_microsecond(us).unwrap_or(if us < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    })
}

fn us_to_ticks_ceil(us: i128, timescale: Timescale) -> u64 {
    let ticks = rescale(us.max(0), Timescale::MICROS, timescale, Rounding::Ceil);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// What a dynamic MPD adds to the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DynamicContext {
    /// `MPD@availabilityStartTime`.
    pub availability_start: Timestamp,
    /// The effective `@timeShiftBufferDepth` (Representation level over MPD
    /// level); `None` means unbounded.
    pub time_shift_buffer_depth: Option<Duration>,
    /// Sum of `@availabilityTimeOffset` over every level that built the URL;
    /// zero unless the caller opted into early requests.
    pub availability_time_offset: SignedDuration,
    /// `FetchTime + minimumUpdatePeriod` where a trailing negative `@r` runs
    /// to when the Period has no known end (A.3.2).
    pub horizon_utc: Option<Timestamp>,
}

impl DynamicContext {
    /// A context with no ATO and no horizon.
    #[must_use]
    pub fn new(availability_start: Timestamp, time_shift_buffer_depth: Option<Duration>) -> Self {
        Self {
            availability_start,
            time_shift_buffer_depth,
            availability_time_offset: SignedDuration::ZERO,
            horizon_utc: None,
        }
    }
}

/// Everything [`SegmentPlan::build`] needs.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlanInput<'a> {
    /// `Representation@id` (`$RepresentationID$`).
    pub representation_id: &'a str,
    /// `Representation@bandwidth` (`$Bandwidth$`).
    pub bandwidth: u64,
    /// The resolved Segment information.
    pub info: &'a SegmentInfo,
    /// PeriodStart from the presentation start.
    pub period_start: Duration,
    /// The Period end in the same domain, when known.
    pub period_end: Option<Duration>,
    /// Dynamic-MPD context; `None` for a static MPD.
    pub dynamic: Option<DynamicContext>,
    /// The parsed `sidx` and the anchor offset (SegmentBase only).
    pub index: Option<(&'a SegmentIndexBox, u64)>,
    /// The caller's bound on a `SegmentTimeline`'s expanded segment count.
    pub max_timeline_segments: u64,
    /// Read a `SegmentTimeline` that steps back from its last step on.
    pub(crate) after_restart: bool,
    /// The media end of the last list accepted, which a list ending more
    /// than the step tolerance before may not step back.
    pub(crate) floor: Option<(u64, broadcast_core::timescale::Timescale, u64)>,
}

impl<'a> PlanInput<'a> {
    /// A static plan starting at 0 with no known end.
    #[must_use]
    pub fn new(
        representation_id: &'a str,
        bandwidth: u64,
        info: &'a SegmentInfo,
        max_timeline_segments: u64,
    ) -> Self {
        Self {
            representation_id,
            bandwidth,
            info,
            period_start: Duration::ZERO,
            period_end: None,
            dynamic: None,
            index: None,
            max_timeline_segments,
            after_restart: false,
            floor: None,
        }
    }
}

/// One Media Segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentRef {
    /// Zero-based position in the plan.
    pub index: u64,
    /// `$Number$` as this MPD derives it: counted from `@startNumber`, or
    /// from 1 when that is absent (5.3.9.5.3), so a later MPD whose window
    /// has moved may give the same segment another number.
    pub number: u64,
    /// `$Number$` counted per Partial Segment (5.3.9.7.1 NOTE 3); equal to
    /// `number` outside a Segment Sequence. Unique within the plan.
    pub partial_number: u64,
    /// Start of this segment (of this Partial Segment within a Sequence) on
    /// the media timeline, in ticks.
    pub time_ticks: u64,
    /// Earliest presentation time of the enclosing Segment Sequence, the
    /// `$Time$` substitution for every Partial Segment (5.3.9.7.2).
    pub sequence_time_ticks: u64,
    /// `$SubNumber$` of this Partial Segment (zero outside a Sequence).
    pub sub_number: u64,
    /// Partial Segments this Segment Sequence holds (one outside a
    /// Sequence); fewer than `@k` for a last Sequence cut short.
    pub partials_per_sequence: u64,
    /// Whether the media template uses `$SubNumber$`.
    pub is_partial: bool,
    /// Duration in ticks.
    pub duration_ticks: u64,
    /// Ticks per second.
    pub timescale: Timescale,
    /// Start relative to the Period start
    /// (`(time - PTO) / timescale` for a timeline).
    pub start: SignedDuration,
    /// [`Self::start`] before rounding, in ticks.
    pub(crate) start_ticks: i128,
    /// PeriodStart from the presentation start, in microseconds.
    pub(crate) period_start_us: i128,
    /// `@presentationTimeOffset` in ticks, of a segment a `SegmentTimeline`
    /// times.
    pub(crate) timeline_offset: Option<u64>,
    /// Duration.
    pub duration: Duration,
    /// The URL reference to resolve against the BaseURL chain; empty means the
    /// BaseURL itself.
    pub reference: String,
    /// The byte range, when the segment is a part of a file.
    pub byte_range: Option<ByteRangeSpec>,
    /// Availability start (dynamic MPD).
    pub available_from: Option<Timestamp>,
    /// Availability end (dynamic MPD with a time-shift buffer).
    pub available_until: Option<Timestamp>,
}

/// An Initialization or Index Segment address.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResourceRef {
    /// URL reference (empty: the BaseURL itself).
    pub reference: String,
    /// Byte range.
    pub byte_range: Option<ByteRangeSpec>,
    /// Availability start (dynamic MPD).
    pub available_from: Option<Timestamp>,
    /// Availability end: that of the last Media Segment.
    pub available_until: Option<Timestamp>,
}

#[derive(Debug, Clone)]
struct Fixed {
    number: u64,
    time: u64,
    start_ticks: i128,
    duration: u64,
    reference: String,
    range: Option<ByteRangeSpec>,
}

#[derive(Debug, Clone)]
enum Kind {
    Duration {
        d: u64,
        start_number: u64,
        sequences: Option<u64>,
        last_duration: u64,
        count: Option<u64>,
    },
    Timeline(TimelineIndex),
    Fixed(Vec<Fixed>),
}

#[derive(Debug, Clone)]
struct Avail {
    ast_us: i128,
    ato_us: i128,
    tsb_us: Option<i128>,
}

#[derive(Debug, Clone)]
struct MediaTemplate {
    template: String,
    representation_id: String,
    bandwidth: u64,
}

/// The ordered Media Segments of one Representation in one Period.
#[derive(Debug, Clone)]
pub struct SegmentPlan {
    kind: Kind,
    timescale: Timescale,
    pto: u64,
    period_start_us: i128,
    avail: Option<Avail>,
    media: Option<MediaTemplate>,
    uses_sub_number: bool,
    init: Option<(String, Option<ByteRangeSpec>)>,
    index: Option<(String, Option<ByteRangeSpec>)>,
    end_number_len: Option<u64>,
    sequence_k: u64,
    has_timeline: bool,
    restart: Option<Restart>,
}

fn fault(template: &str, f: TemplateFault) -> AddressError {
    AddressError::InvalidTemplate {
        template: template.to_owned(),
        fault: f,
    }
}

fn url_ref(u: &UrlType) -> (String, Option<ByteRangeSpec>) {
    (u.source_url.clone().unwrap_or_default(), u.range)
}

fn period_end_media_ticks(
    multi: &ResolvedMulti,
    input: &PlanInput<'_>,
    period_duration_ticks: Option<u64>,
) -> Option<u64> {
    let pto = multi.presentation_time_offset;
    if let Some(pd) = period_duration_ticks {
        return Some(pd.saturating_add(pto));
    }
    let dynamic = input.dynamic.as_ref()?;
    let horizon = dynamic.horizon_utc?;
    let rel = i128::from(horizon.as_microsecond())
        .saturating_sub(i128::from(dynamic.availability_start.as_microsecond()))
        .saturating_sub(duration_micros(input.period_start));
    Some(us_to_ticks_ceil(rel, multi.timescale).saturating_add(pto))
}

impl SegmentPlan {
    /// Build the plan.
    ///
    /// # Errors
    /// [`AddressError`]: the Representation is to be dropped (or, for
    /// [`AddressError::IndexRequired`], planned again once the `sidx` is
    /// fetched).
    pub fn build(input: &PlanInput<'_>) -> Result<Self, AddressError> {
        let avail = input.dynamic.as_ref().map(|d| Avail {
            ast_us: d.availability_start.as_microsecond() as i128,
            ato_us: d.availability_time_offset.as_micros(),
            tsb_us: d.time_shift_buffer_depth.map(duration_micros),
        });
        let mut plan = match input.info {
            SegmentInfo::Template(t) => Self::from_template(input, t)?,
            SegmentInfo::List(l) => Self::from_list(input, l)?,
            SegmentInfo::Base(b) => Self::from_base(input, b)?,
            _ => return Err(AddressError::UnsupportedFeature),
        };
        plan.avail = avail;
        plan.period_start_us = duration_micros(input.period_start);
        Ok(plan)
    }

    fn period_duration_us(input: &PlanInput<'_>) -> Option<i128> {
        input.period_end.map(|e| {
            duration_micros(e)
                .saturating_sub(duration_micros(input.period_start))
                .max(0)
        })
    }

    fn from_template(input: &PlanInput<'_>, t: &TemplateInfo) -> Result<Self, AddressError> {
        let media = t
            .media
            .as_deref()
            .ok_or(AddressError::MissingMediaTemplate)?;
        let used = template::scan_media(media).map_err(|f| fault(media, f))?;
        let mut init = t.multi.base.initialization.as_ref().map(url_ref);
        if let Some(tpl) = &t.initialization {
            template::scan_initialization(tpl).map_err(|f| fault(tpl, f))?;
            init = Some((
                template::substitute(tpl, input.representation_id, None, None, input.bandwidth)
                    .map_err(|e| fault(tpl, e.fault()))?,
                None,
            ));
        }
        let mut index = t.multi.base.representation_index.as_ref().map(url_ref);
        if let Some(tpl) = &t.index {
            let used = template::scan(tpl).map_err(|f| fault(tpl, f))?;
            if !used.number && !used.time {
                index = Some((
                    template::substitute(tpl, input.representation_id, None, None, input.bandwidth)
                        .map_err(|e| fault(tpl, e.fault()))?,
                    None,
                ));
            }
        }
        let m = &t.multi;
        let timeline_sequences = m.timeline.as_ref().is_some_and(|tl| {
            tl.entries
                .iter()
                .any(|e| e.k.is_some_and(|k| k > 1) || e.ssp.is_some())
                || tl.patterns.iter().any(|p| {
                    p.runs
                        .iter()
                        .any(|r| r.k.is_some_and(|k| k > 1) || r.ssp.is_some())
                })
        });
        let k = sequence_k(m.k);
        if (k > 1 || timeline_sequences) && used.time && !used.sub_number {
            return Err(AddressError::UnsupportedFeature);
        }
        let ts = m.timescale;
        let pd_us = Self::period_duration_us(input);
        let pd_ticks = pd_us.map(|d| us_to_ticks_ceil(d, ts));
        let (kind, end_number_len) = if let Some(tl) = &m.timeline {
            let end = period_end_media_ticks(m, input, pd_ticks);
            let idx = Self::timeline(input, tl, m.start_number, end)?;
            let cap = m.end_number.map(|en| {
                if used.sub_number {
                    idx.count_up_to_number(en)
                } else {
                    idx.count_up_to_partial_number(en)
                }
            });
            (Kind::Timeline(idx), cap)
        } else if let Some(d) = m.duration {
            if d == 0 || d < k {
                return Err(AddressError::ZeroSegmentDuration);
            }
            Self::duration_kind(m, d, k, used.sub_number, pd_us, pd_ticks)?
        } else {
            let seg = Fixed {
                number: m.start_number,
                time: 0,
                start_ticks: 0,
                duration: pd_ticks.unwrap_or(0),
                reference: String::new(),
                range: None,
            };
            (Kind::Fixed(vec![seg]), None)
        };
        Ok(Self {
            has_timeline: matches!(kind, Kind::Timeline(_)),
            restart: match &kind {
                Kind::Timeline(index) => index.restart(),
                _ => None,
            },
            kind,
            timescale: ts,
            pto: m.presentation_time_offset,
            period_start_us: 0,
            avail: None,
            media: Some(MediaTemplate {
                template: media.to_owned(),
                representation_id: input.representation_id.to_owned(),
                bandwidth: input.bandwidth,
            }),
            uses_sub_number: used.sub_number,
            init,
            index,
            end_number_len,
            sequence_k: k,
        })
    }

    /// A `@duration` template: Sequences of `d` ticks numbered from
    /// `@startNumber` (5.3.9.5.3), each of `k` Partials (5.3.9.7.1 case 1).
    /// The last Sequence of a Period that ends inside it holds the Partials
    /// that start before the end, and `@endSubNumber` caps its Partials
    /// (5.3.9.7.2); `@endNumber` caps the Sequences, or the Partials when the
    /// template counts Partials with `$Number$` alone.
    fn duration_kind(
        m: &ResolvedMulti,
        d: u64,
        k: u64,
        sub_numbered: bool,
        pd_us: Option<i128>,
        pd_ticks: Option<u64>,
    ) -> Result<(Kind, Option<u64>), AddressError> {
        let mut sequences = pd_us.map(|dur| {
            let num = dur.saturating_mul(i128::from(m.timescale.get()));
            let den = i128::from(d).saturating_mul(MICROS);
            let c = num.div_euclid(den) + i128::from(num.rem_euclid(den) != 0);
            u64::try_from(c).unwrap_or(u64::MAX)
        });
        let end_cap = m.end_number.map(|en| {
            if en < m.start_number {
                0
            } else {
                (en - m.start_number).saturating_add(1)
            }
        });
        if let (Some(cap), true) = (end_cap, sub_numbered || k == 1) {
            sequences = Some(sequences.map_or(cap, |c| c.min(cap)));
        }
        let mut last_duration = d;
        let count = match sequences {
            Some(0) => Some(0),
            Some(c) => {
                let full = times_u64(c - 1, d)?;
                if let Some(pd) = pd_ticks {
                    last_duration = pd.saturating_sub(full).clamp(1, d);
                }
                let mut last = partials_starting_before(last_duration, d, k);
                if let (Some(en), true) = (m.end_sub_number, k > 1) {
                    last = last.min(en.saturating_add(1));
                }
                Some(
                    times_u64(c - 1, k)?
                        .checked_add(last)
                        .ok_or(AddressError::Overflow)?,
                )
            }
            None => None,
        };
        let count = match (end_cap, sub_numbered || k == 1) {
            (Some(cap), false) => Some(count.map_or(cap, |c| c.min(cap))),
            _ => count,
        };
        Ok((
            Kind::Duration {
                d,
                start_number: m.start_number,
                sequences,
                last_duration,
                count,
            },
            None,
        ))
    }

    fn timeline(
        input: &PlanInput<'_>,
        timeline: &broadcast_dash::SegmentTimeline,
        start_number: u64,
        end: Option<u64>,
    ) -> Result<TimelineIndex, AddressError> {
        if input.after_restart {
            TimelineIndex::build_live_above(
                timeline,
                start_number,
                end,
                input.max_timeline_segments,
                input.floor,
            )
        } else {
            TimelineIndex::build(timeline, start_number, end, input.max_timeline_segments)
        }
    }

    fn from_list(input: &PlanInput<'_>, l: &ListInfo) -> Result<Self, AddressError> {
        let m = &l.multi;
        let ts = m.timescale;
        let pd_ticks = Self::period_duration_us(input).map(|d| us_to_ticks_ceil(d, ts));
        let timeline = match &m.timeline {
            Some(tl) => {
                let end = period_end_media_ticks(m, input, pd_ticks);
                Some(Self::timeline(input, tl, m.start_number, end)?)
            }
            None => None,
        };
        let segs = list::expand(l, timeline.as_ref(), pd_ticks)?;
        let pto = i128::from(m.presentation_time_offset);
        let fixed = segs
            .into_iter()
            .map(|s| Fixed {
                number: s.number,
                time: s.time,
                start_ticks: if timeline.is_some() {
                    i128::from(s.time) - pto
                } else {
                    i128::from(s.time)
                },
                duration: s.duration,
                reference: s.reference,
                range: s.range,
            })
            .collect();
        Ok(Self {
            kind: Kind::Fixed(fixed),
            timescale: ts,
            pto: m.presentation_time_offset,
            period_start_us: 0,
            avail: None,
            media: None,
            init: m.base.initialization.as_ref().map(url_ref),
            index: m.base.representation_index.as_ref().map(url_ref),
            end_number_len: None,
            sequence_k: 1,
            has_timeline: timeline.is_some(),
            restart: timeline.as_ref().and_then(TimelineIndex::restart),
            uses_sub_number: false,
        })
    }

    fn from_base(input: &PlanInput<'_>, b: &BaseInfo) -> Result<Self, AddressError> {
        let init = b.initialization.as_ref().map(url_ref);
        let index = b
            .representation_index
            .as_ref()
            .map(url_ref)
            .or_else(|| b.index_range.map(|r| (String::new(), Some(r))));
        let pto = b.presentation_time_offset.unwrap_or(0);
        let base_ts = b.effective_timescale();
        if let Some(r) = &b.index_range {
            let (sidx, anchor) = input.index.ok_or(AddressError::IndexRequired)?;
            let _ = base_index::anchor_after(r)?;
            let ts = sidx.timescale.ok_or(AddressError::SidxZeroTimescale)?;
            let segs: Vec<IndexedSegment> = base_index::segments(sidx, anchor)?;
            let fixed = segs
                .into_iter()
                .enumerate()
                .map(|(i, s)| Fixed {
                    number: i as u64 + 1,
                    time: s.time,
                    start_ticks: i128::from(s.time) - i128::from(pto),
                    duration: s.duration,
                    reference: String::new(),
                    range: Some(s.range),
                })
                .collect();
            return Ok(Self {
                kind: Kind::Fixed(fixed),
                timescale: ts,
                pto,
                period_start_us: 0,
                avail: None,
                media: None,
                init,
                index,
                end_number_len: None,
                sequence_k: 1,
                has_timeline: false,
                restart: None,
                uses_sub_number: false,
            });
        }
        let pd_ticks = Self::period_duration_us(input).map(|d| us_to_ticks_ceil(d, base_ts));
        let seg = Fixed {
            number: 1,
            time: 0,
            start_ticks: 0,
            duration: pd_ticks.unwrap_or(0),
            reference: String::new(),
            range: None,
        };
        Ok(Self {
            kind: Kind::Fixed(vec![seg]),
            timescale: base_ts,
            pto,
            period_start_us: 0,
            avail: None,
            media: None,
            init,
            index,
            end_number_len: None,
            sequence_k: 1,
            has_timeline: false,
            restart: None,
            uses_sub_number: false,
        })
    }

    /// `@timescale` in effect.
    #[must_use]
    pub fn timescale(&self) -> Timescale {
        self.timescale
    }

    /// `@presentationTimeOffset` in ticks.
    #[must_use]
    pub fn presentation_time_offset(&self) -> u64 {
        self.pto
    }

    /// PeriodStart in whole microseconds from the presentation start.
    #[must_use]
    pub fn period_start(&self) -> Duration {
        micros_to_duration(self.period_start_us)
    }

    /// Internal microseconds form of [`Self::period_start`] for the
    /// availability arithmetic.
    #[must_use]
    pub(crate) fn period_start_micros(&self) -> i128 {
        self.period_start_us
    }

    /// Whether availability data is attached (dynamic MPD).
    #[must_use]
    pub fn is_dynamic(&self) -> bool {
        self.avail.is_some()
    }

    /// Number of segments; `None` when the plan is open-ended (a duration
    /// template of a Period with no known end).
    #[must_use]
    pub fn len(&self) -> Option<u64> {
        let raw = match &self.kind {
            Kind::Duration { count, .. } => *count,
            Kind::Timeline(t) => Some(t.len()),
            Kind::Fixed(v) => Some(v.len() as u64),
        };
        match (raw, self.end_number_len) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, None) => a,
            (None, b) => b,
        }
    }

    /// Where a search over the segments may stop.
    pub(crate) fn search_bound(&self) -> u64 {
        self.len().unwrap_or(UNBOUNDED_COUNT)
    }

    /// Whether the plan has no segment.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    fn reference(
        &self,
        number: u64,
        time: u64,
        sub_number: u64,
        partial_number: u64,
        fixed: Option<&str>,
    ) -> Result<String, AddressError> {
        match (&self.media, fixed) {
            (Some(m), _) => template::substitute_sequence(
                &m.template,
                &m.representation_id,
                Some(if self.uses_sub_number {
                    number
                } else {
                    partial_number
                }),
                Some(time),
                self.uses_sub_number.then_some(sub_number),
                m.bandwidth,
            )
            .map_err(|e| match e {
                TemplateError::MissingNumber => AddressError::MissingTemplateValue {
                    template: m.template.clone(),
                    which: "number",
                },
                TemplateError::MissingTime => AddressError::MissingTemplateValue {
                    template: m.template.clone(),
                    which: "time",
                },
                TemplateError::Invalid(f) => fault(&m.template, f),
                _ => AddressError::UnsupportedFeature,
            }),
            (None, Some(r)) => Ok(r.to_owned()),
            (None, None) => Ok(String::new()),
        }
    }

    /// The segment at zero-based `index`; `Ok(None)` past the end.
    ///
    /// # Errors
    /// [`AddressError`] when a media template cannot be rendered (a template
    /// naming a value the plan has none for, which [`SegmentPlan::build`]
    /// already refuses) or the index arithmetic overflows.
    pub fn get(&self, index: u64) -> Result<Option<SegmentRef>, AddressError> {
        if self.len().is_some_and(|n| index >= n) {
            return Ok(None);
        }
        let (
            number,
            partial_number,
            time,
            sequence_time,
            start_ticks,
            duration,
            reference,
            range,
            sub_number,
            partials,
            is_partial,
        ) = match &self.kind {
            Kind::Duration {
                d,
                start_number,
                sequences,
                last_duration,
                ..
            } => {
                let k = self.sequence_k;
                let (sequence_index, sub) = (index / k, index % k);
                let sequence_time = times_u64(sequence_index, *d)?;
                let last = sequences.is_some_and(|c| sequence_index + 1 == c);
                let span = if last { *last_duration } else { *d };
                let held = if last {
                    partials_starting_before(span, *d, k)
                } else {
                    k
                };
                let offset = partial_offset(sub, *d, k);
                let end = partial_offset(sub + 1, *d, k).min(span);
                if end <= offset {
                    return Ok(None);
                }
                let number = start_number
                    .checked_add(sequence_index)
                    .ok_or(AddressError::Overflow)?;
                let partial_number = start_number
                    .checked_add(index)
                    .ok_or(AddressError::Overflow)?;
                let reference = self.reference(number, sequence_time, sub, partial_number, None)?;
                let partial_start = sequence_time
                    .checked_add(offset)
                    .ok_or(AddressError::Overflow)?;
                (
                    if self.uses_sub_number {
                        number
                    } else {
                        partial_number
                    },
                    partial_number,
                    partial_start,
                    sequence_time,
                    i128::from(partial_start),
                    end - offset,
                    reference,
                    None,
                    sub,
                    held,
                    self.uses_sub_number,
                )
            }
            Kind::Timeline(t) => {
                let Some(s) = t.segment(index) else {
                    return Ok(None);
                };
                let reference = self.reference(
                    s.number,
                    s.sequence_time,
                    s.sub_number,
                    s.partial_number,
                    None,
                )?;
                (
                    if self.uses_sub_number {
                        s.number
                    } else {
                        s.partial_number
                    },
                    s.partial_number,
                    s.time,
                    s.sequence_time,
                    i128::from(s.time) - i128::from(self.pto),
                    s.duration,
                    reference,
                    None,
                    s.sub_number,
                    s.partials_per_sequence,
                    self.uses_sub_number,
                )
            }
            Kind::Fixed(v) => {
                let Some(f) = usize::try_from(index).ok().and_then(|i| v.get(i)) else {
                    return Ok(None);
                };
                let reference =
                    self.reference(f.number, f.time, 0, f.number, Some(&f.reference))?;
                (
                    f.number,
                    f.number,
                    f.time,
                    f.time,
                    f.start_ticks,
                    f.duration,
                    reference,
                    f.range,
                    0,
                    1,
                    false,
                )
            }
        };
        let start_us = ticks_to_micros(start_ticks, self.timescale);
        let duration_us = ticks_to_micros(i128::from(duration), self.timescale);
        let (available_from, available_until) = match &self.avail {
            Some(a) => (
                Some(segment_available_from_ticks(
                    a.ast_us,
                    self.period_start_us,
                    start_ticks,
                    i128::from(duration),
                    self.timescale,
                    a.ato_us,
                )),
                segment_available_until_ticks(
                    a.ast_us,
                    self.period_start_us,
                    start_ticks,
                    i128::from(duration),
                    self.timescale,
                    a.tsb_us,
                ),
            ),
            None => (None, None),
        };
        Ok(Some(SegmentRef {
            index,
            number,
            partial_number,
            time_ticks: time,
            sequence_time_ticks: sequence_time,
            sub_number,
            partials_per_sequence: partials,
            is_partial,
            duration_ticks: duration,
            timescale: self.timescale,
            start: micros_to_signed(start_us),
            start_ticks,
            period_start_us: self.period_start_us,
            timeline_offset: self.has_timeline.then_some(self.pto),
            duration: micros_to_duration(duration_us),
            reference,
            byte_range: range,
            available_from: available_from.map(micros_to_timestamp),
            available_until: available_until.map(micros_to_timestamp),
        }))
    }

    /// The segments in order. For an open-ended plan this never ends; bound it
    /// with `take`.
    pub fn iter(&self) -> impl Iterator<Item = SegmentRef> + '_ {
        let mut i = 0u64;
        std::iter::from_fn(move || {
            let r = match self.get(i) {
                Ok(Some(s)) => s,
                _ => return None,
            };
            i += 1;
            Some(r)
        })
    }

    /// The Initialization Segment address, with its availability window.
    #[must_use]
    pub fn init(&self) -> Option<ResourceRef> {
        self.init
            .as_ref()
            .map(|(reference, range)| self.resource(reference, *range))
    }

    /// The Index Segment address (the `sidx` of a SegmentBase Representation,
    /// or a `RepresentationIndex`).
    #[must_use]
    pub fn index(&self) -> Option<ResourceRef> {
        self.index
            .as_ref()
            .map(|(reference, range)| self.resource(reference, *range))
    }

    fn resource(&self, reference: &str, range: Option<ByteRangeSpec>) -> ResourceRef {
        let from = self
            .avail
            .as_ref()
            .map(|a| micros_to_timestamp(init_available_from(a.ast_us, self.period_start_us)));
        let until =
            self.len()
                .and_then(|n| n.checked_sub(1))
                .and_then(|last| match self.get(last) {
                    Ok(Some(s)) => s.available_until,
                    _ => None,
                });
        ResourceRef {
            reference: reference.to_owned(),
            byte_range: range,
            available_from: from,
            available_until: until,
        }
    }

    /// Index of the last segment whose Period-relative start is at or before
    /// `period_time`; `None` before the first segment.
    pub fn index_at_or_before(
        &self,
        period_time: SignedDuration,
    ) -> Result<Option<u64>, AddressError> {
        let (mut lo, mut hi) = (0u64, self.search_bound());
        while lo < hi {
            let mid = lo + (hi - lo) / BISECTION_DIVISOR;
            match self.get(mid) {
                Ok(Some(s)) if s.start <= period_time => lo = mid + 1,
                Ok(Some(_)) | Ok(None) | Err(_) => hi = mid,
            }
        }
        Ok(lo.checked_sub(1))
    }

    /// Every break between two `SegmentTimeline` runs this plan bridged, in
    /// media order (empty for a plan that has no timeline). The ticks are
    /// `@timescale` ticks of this representation — see
    /// [`TimelineBoundary`](super::timeline::TimelineBoundary).
    #[must_use]
    pub fn timeline_boundaries(&self) -> Vec<super::timeline::TimelineBoundary> {
        match &self.kind {
            Kind::Timeline(idx) => idx.boundaries(),
            _ => Vec::new(),
        }
    }

    /// Where the media time went back within the list this plan is of the
    /// last part of.
    pub(crate) fn restart(&self) -> Option<Restart> {
        self.restart
    }

    /// Availability start of the segment at `index`.
    pub fn available_from(&self, index: u64) -> Result<Option<Timestamp>, AddressError> {
        Ok(self.get(index)?.and_then(|s| s.available_from))
    }

    /// Availability end of the segment at `index`.
    pub fn available_until(&self, index: u64) -> Result<Option<Timestamp>, AddressError> {
        Ok(self.get(index)?.and_then(|s| s.available_until))
    }

    /// The first index, and the number of segments, for which `pred` holds on
    /// a monotone-in-index predicate over `[0, bound)`: the count of leading
    /// indices where `pred` is true.
    pub(crate) fn leading_true(
        &self,
        bound: u64,
        pred: impl Fn(&SegmentRef) -> bool,
    ) -> Result<u64, AddressError> {
        let (mut lo, mut hi) = (0u64, bound);
        while lo < hi {
            let mid = lo + (hi - lo) / BISECTION_DIVISOR;
            match self.get(mid) {
                Ok(Some(s)) if pred(&s) => lo = mid + 1,
                Ok(Some(_)) | Ok(None) | Err(_) => hi = mid,
            }
        }
        Ok(lo)
    }

    /// The Sequence duration of a `@duration` template, with its `@k`.
    pub(crate) fn constant_duration(&self) -> Option<(u64, u64)> {
        match &self.kind {
            Kind::Duration { d, .. } => Some((*d, self.sequence_k)),
            _ => None,
        }
    }

    pub(crate) fn avail_parts(&self) -> Option<(i128, i128)> {
        self.avail.as_ref().map(|a| (a.ast_us, a.ato_us))
    }
}

#[cfg(test)]
mod tests {
    use super::{micros_to_signed, micros_to_timestamp};
    use crate::address::{PlanOptions, plan_representation};
    use crate::selection::RepRef;
    use broadcast_core::ParseWith;
    use broadcast_dash::Mpd;
    use jiff::{SignedDuration, Timestamp};

    const NS: &str = "urn:mpeg:dash:schema:mpd:2011";

    fn plan_of(template: &str) -> super::SegmentPlan {
        let xml = format!(
            r#"<?xml version="1.0"?><MPD xmlns="{NS}" type="static" mediaPresentationDuration="PT6S"><Period><AdaptationSet mimeType="video/mp4">{template}<Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
        );
        let m = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
            .unwrap_or_else(|e| panic!("{e}\n{xml}"));
        plan_representation(
            &m,
            RepRef::at(0, 0, 0),
            &PlanOptions::new(crate::limits::AddressBounds {
                max_timeline_segments: 1_000_000,
                max_base_candidates: 64,
            }),
        )
        .unwrap_or_else(|e| panic!("{e}"))
        .plan
    }

    #[test]
    fn a_signed_duration_saturates_at_both_ends() {
        assert_eq!(micros_to_signed(i128::MAX), SignedDuration::MAX);
        assert_eq!(micros_to_signed(i128::MIN), SignedDuration::MIN);
        assert_eq!(micros_to_signed(-1).as_micros(), -1);
        assert_eq!(micros_to_signed(1_500_000).as_micros(), 1_500_000);
        assert_eq!(micros_to_signed(0).as_micros(), 0);
    }

    #[test]
    fn a_timestamp_saturates_at_both_ends() {
        assert_eq!(micros_to_timestamp(i128::MAX), Timestamp::MAX);
        assert_eq!(micros_to_timestamp(i128::MIN), Timestamp::MIN);
        assert_eq!(micros_to_timestamp(0), Timestamp::UNIX_EPOCH);
        assert_eq!(
            micros_to_timestamp(1_000_000),
            Timestamp::from_second(1).unwrap()
        );
    }

    #[test]
    fn a_constant_duration_is_reported_only_for_a_duration_template() {
        let duration =
            plan_of(r#"<SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s"/>"#);
        assert_eq!(duration.constant_duration(), Some((2000, 1)));
        let timeline = plan_of(
            r#"<SegmentTemplate timescale="1000" media="$Time$.m4s"><SegmentTimeline><S t="0" d="2000" r="1"/></SegmentTimeline></SegmentTemplate>"#,
        );
        assert_eq!(timeline.constant_duration(), None);
    }
}
