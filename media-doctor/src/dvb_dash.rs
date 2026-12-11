//! DVB-DASH profile rules: ETSI TS 103 285 V1.4.1 clause 4
//! (`private/specs/etsi_ts_103_285_v01.04.01_dvb_mpeg_dash_profile.pdf`,
//! transcribed in `private/specs-verified/dash/etsi-ts-103-285/ch04-dash-constraints-http-sync.md`).
//!
//! [`check_dash_mpd`](crate::check_dash_mpd) applies them to an MPD whose
//! `@profiles` names `urn:dvb:dash:profile:dvb-dash:2014` or `:2017`
//! (clause 4.1). A "shall" or "It is mandatory" of the clause is an
//! [`Severity::Error`]; a construct the clause excludes from the profile or
//! lets a player ignore ("may be ignored", "can be ignored"), and a "should",
//! is a [`Severity::Warning`], because a DVB player may skip that part of the
//! MPD.
//!
//! | Rule | Severity | Clause |
//! |---|---|---|
//! | `dvb-dash-mpd-size` | Error | 4.5: the MPD is at most 256 Kbytes |
//! | `dvb-dash-period-count` | Error | 4.5: at most 64 Periods |
//! | `dvb-dash-adaptation-set-count` | Error | 4.5: at most 16 AdaptationSets per Period |
//! | `dvb-dash-representation-count` | Error | 4.5: at most 16 Representations per AdaptationSet |
//! | `dvb-dash-segment-duration-min` | Error | 4.5: a segment lasts at least 960 ms, the last of a Period excepted |
//! | `dvb-dash-segment-duration-max` | Error | 4.5: a video or audio segment lasts at most 15 s where subsegments are not signalled |
//! | `dvb-dash-period-segment-list` | Error | 4.2.2: `Period.SegmentList` shall not be present |
//! | `dvb-dash-segment-list` | Warning | 4.1 (segment list addressing is excluded), 4.2.7, 4.2.8: an AdaptationSet or Representation SegmentList may be ignored |
//! | `dvb-dash-video-main-role` | Error | 4.2.2: several video AdaptationSets need one with Role `main` |
//! | `dvb-dash-xlink-on-request` | Warning | 4.1, 4.2.2: xlink with `@actuate="onRequest"` is excluded and may be ignored |
//! | `dvb-dash-content-type` | Warning | 4.2.4, 4.2.7: an AdaptationSet without `@contentType` may be ignored |
//! | `dvb-dash-switching` | Warning | 4.2.4: a multi-Representation live AdaptationSet needs `@segmentAlignment`, `@startWithSAP` 1 or 2, and `MPD@maxSegmentDuration` or a static MPD |
//! | `dvb-dash-live-addressing` | Warning | 4.2.4: a live AdaptationSet needs a SegmentTemplate on itself or on every Representation |
//! | `dvb-dash-on-demand-switching` | Warning | 4.2.7: a multi-Representation On Demand AdaptationSet needs `@subsegmentAlignment` true and `@subsegmentStartsWithSAP` 1 or 2 |
//! | `dvb-dash-on-demand-addressing` | Warning | 4.2.7, 4.2.8: an On Demand Representation needs its own BaseURL and `SegmentBase@indexRange` |
//! | `dvb-dash-mime-type` | Warning | 4.2.5, 4.2.8: `@mimeType` other than `video`/`audio`/`application`/`text` `/mp4` |
//! | `dvb-dash-representation-profile` | Warning | 4.2.5, 4.2.8: the inferred `@profiles` lacks the `isoff-ext-live` / `isoff-ext-on-demand` URN |
//! | `dvb-dash-absolute-base-url` | Warning | 4.2.4, 4.2.5: in a live Period, an AdaptationSet or Representation with an absolute BaseURL may be ignored |
//! | `dvb-dash-availability-time-offset` | Error | 4.2.9: `SegmentTemplate@availabilityTimeOffset` exceeds the segment duration |
//! | `dvb-dash-low-latency-service-description` | Warning | 4.2.9: low latency content should be described by a ServiceDescription with at most one Latency and one PlaybackRate |
//! | `dvb-dash-video-representation-attributes` | Error | 4.4: a video Representation without `@width`/`@height`/`@frameRate` on itself or its AdaptationSet |
//! | `dvb-dash-video-sar` | Warning | 4.4: a video Representation should have or inherit `@sar` |
//! | `dvb-dash-video-adaptation-set-attributes` | Warning | 4.4: a video AdaptationSet should carry `@maxWidth`/`@maxHeight`/`@maxFrameRate` (or the common value) and `@par` |
//! | `dvb-dash-utc-timing` | Warning | 4.7.2: a dynamic MPD, or one with `@availabilityStartTime`, should carry a UTCTiming of a listed scheme |
//!
//! Readings the clause leaves to the checker:
//! - A Period is live (clause 4.2.3) when a SegmentTemplate appears anywhere
//!   in it, and On Demand (clause 4.2.6) otherwise, so the 4.2.6 rule
//!   "Period.SegmentTemplate shall not be present" cannot be broken.
//! - `@contentType="video"` and `"audio"` identify video and audio
//!   AdaptationSets, as clause 4.4 names them.
//! - Subsegments are signalled (clause 4.5) by `MPD@maxSubsegmentDuration`,
//!   `SegmentTemplate@index`, a `RepresentationIndex` or `SegmentBase@indexRange`.
//!   A Segment Index carried only inside the segments is not visible in the
//!   MPD, so a segment over 15 s without one of those is reported.
//! - A segment is the last of its Period when it is the last `S` of a
//!   SegmentTimeline without repeats, or the only `@duration` segment of a
//!   Period no longer than it. A dynamic MPD's last `S` is its live edge, not
//!   necessarily the Period's end; it is still exempted.
//! - An AdaptationSet-level template is checked once for the AdaptationSet,
//!   not once for every Representation that inherits it.

use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::impl_spec_display;
use broadcast_core::timescale::{Rounding, Timescale, to_duration};
use broadcast_dash::descriptors::SCHEME_ROLE;
use broadcast_dash::inherit::{SegmentInfo, TemplateInfo, resolve_segment_info};
use broadcast_dash::utc_timing::UtcScheme;
use broadcast_dash::{
    Actuate, AdaptationSet, BaseUrl, Mpd, Period, PresentationType, Representation,
    ServiceDescription, Xlink,
};

use crate::report::{Finding, Location, Report, Severity};

/// Clause 4.1 a): the DVB DASH profile of 2014.
pub const PROFILE_DVB_DASH_2014: &str = "urn:dvb:dash:profile:dvb-dash:2014";
/// Clause 4.1 b): the DVB DASH profile of 2017.
pub const PROFILE_DVB_DASH_2017: &str = "urn:dvb:dash:profile:dvb-dash:2017";
/// Clause 4.2.5: the Representation profile of a live Period.
const PROFILE_EXT_LIVE: &str = "urn:dvb:dash:profile:dvb-dash:isoff-ext-live:2014";
/// Clause 4.2.8: the Representation profile of an On Demand Period.
const PROFILE_EXT_ON_DEMAND: &str = "urn:dvb:dash:profile:dvb-dash:isoff-ext-on-demand:2014";
/// Clause 4.2.2: the Role value one of several video AdaptationSets carries.
const ROLE_MAIN: &str = "main";
/// Clause 4.2.5 / 4.2.8: the `@mimeType` prefixes a DVB player processes.
const MP4_MIME_TYPES: [&str; 4] = ["video/mp4", "audio/mp4", "application/mp4", "text/mp4"];
/// Clause 4.4: `@contentType` of a video AdaptationSet.
const CONTENT_TYPE_VIDEO: &str = "video";
/// Clause 4.5: `@contentType` of an audio AdaptationSet.
const CONTENT_TYPE_AUDIO: &str = "audio";
/// Clauses 4.2.4 and 4.2.7: the SAP types a switchable AdaptationSet starts
/// its segments or subsegments with.
const SWITCHABLE_SAP_TYPES: [u8; 2] = [1, 2];
/// Clause 4.2.9: a usable ServiceDescription has at most this many Latency
/// and PlaybackRate elements each.
const MAX_SERVICE_DESCRIPTION_ENTRIES: usize = 1;
/// Clause 4.7.2: the UTCTiming schemes a dynamic DVB-DASH MPD should offer.
const LISTED_UTC_SCHEMES: [UtcScheme; 5] = [
    UtcScheme::Ntp,
    UtcScheme::HttpHead,
    UtcScheme::HttpXsdate,
    UtcScheme::HttpIso,
    UtcScheme::HttpNtp,
];
/// ETSI TS 103 285 V1.4.1 clause 4.5: "The MPD size ... shall not exceed 256
/// Kbytes". Neither clause 4.5 nor the clause 3 definitions say whether a
/// Kbyte is 1000 or 1024 bytes; 1024 is read, the larger, so an MPD that
/// meets either reading is not reported.
const MAX_MPD_BYTES: usize = 256 * 1024;
/// ETSI TS 103 285 V1.4.1 clause 4.5: "a maximum of 64 periods".
const MAX_PERIODS: usize = 64;
/// ETSI TS 103 285 V1.4.1 clause 4.5: "a maximum of 16 adaptation sets per period".
const MAX_ADAPTATION_SETS: usize = 16;
/// ETSI TS 103 285 V1.4.1 clause 4.5: "a maximum of 16 representations per adaptation set".
const MAX_REPRESENTATIONS: usize = 16;
/// ETSI TS 103 285 V1.4.1 clause 4.5: "Segment duration shall be at least 960 ms".
const MIN_SEGMENT_DURATION: Duration = Duration::from_millis(960);
/// ETSI TS 103 285 V1.4.1 clause 4.5: a video or audio segment lasts "not more than 15 seconds".
const MAX_SEGMENT_DURATION: Duration = Duration::from_secs(15);

/// One DVB-DASH rule of ETSI TS 103 285 V1.4.1 clause 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DvbDashRule {
    /// Clause 4.5: MPD size.
    MpdSize,
    /// Clause 4.5: Period count.
    PeriodCount,
    /// Clause 4.5: AdaptationSets per Period.
    AdaptationSetCount,
    /// Clause 4.5: Representations per AdaptationSet.
    RepresentationCount,
    /// Clause 4.5: minimum segment duration.
    SegmentDurationMin,
    /// Clause 4.5: maximum video and audio segment duration.
    SegmentDurationMax,
    /// Clause 4.2.2: `Period.SegmentList`.
    PeriodSegmentList,
    /// Clauses 4.1, 4.2.7 and 4.2.8: AdaptationSet or Representation segment lists.
    SegmentList,
    /// Clause 4.2.2: Role `main` among several video AdaptationSets.
    VideoMainRole,
    /// Clauses 4.1 and 4.2.2: xlink resolved on request.
    XlinkOnRequest,
    /// Clauses 4.2.4 and 4.2.7: `AdaptationSet@contentType`.
    ContentType,
    /// Clause 4.2.4: switching across the Representations of a live AdaptationSet.
    Switching,
    /// Clause 4.2.4: SegmentTemplate addressing of a live AdaptationSet.
    LiveAddressing,
    /// Clause 4.2.7: switching across the Representations of an On Demand AdaptationSet.
    OnDemandSwitching,
    /// Clauses 4.2.7 and 4.2.8: BaseURL and index addressing of an On Demand Representation.
    OnDemandAddressing,
    /// Clauses 4.2.5 and 4.2.8: `@mimeType`.
    MimeType,
    /// Clauses 4.2.5 and 4.2.8: the inferred Representation `@profiles`.
    RepresentationProfile,
    /// Clauses 4.2.4 and 4.2.5: absolute BaseURLs in a live Period.
    AbsoluteBaseUrl,
    /// Clause 4.2.9: `SegmentTemplate@availabilityTimeOffset`.
    AvailabilityTimeOffset,
    /// Clause 4.2.9: the ServiceDescription of low latency content.
    LowLatencyServiceDescription,
    /// Clause 4.4: video Representation `@width`/`@height`/`@frameRate`.
    VideoRepresentationAttributes,
    /// Clause 4.4: video Representation `@sar`.
    VideoSar,
    /// Clause 4.4: video AdaptationSet selection attributes.
    VideoAdaptationSetAttributes,
    /// Clause 4.7.2: UTCTiming.
    UtcTiming,
}

impl DvbDashRule {
    /// Every rule, in the order of the module table.
    pub const ALL: [Self; 24] = [
        Self::MpdSize,
        Self::PeriodCount,
        Self::AdaptationSetCount,
        Self::RepresentationCount,
        Self::SegmentDurationMin,
        Self::SegmentDurationMax,
        Self::PeriodSegmentList,
        Self::SegmentList,
        Self::VideoMainRole,
        Self::XlinkOnRequest,
        Self::ContentType,
        Self::Switching,
        Self::LiveAddressing,
        Self::OnDemandSwitching,
        Self::OnDemandAddressing,
        Self::MimeType,
        Self::RepresentationProfile,
        Self::AbsoluteBaseUrl,
        Self::AvailabilityTimeOffset,
        Self::LowLatencyServiceDescription,
        Self::VideoRepresentationAttributes,
        Self::VideoSar,
        Self::VideoAdaptationSetAttributes,
        Self::UtcTiming,
    ];

    /// The rule id a [`Finding`] carries.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::MpdSize => "dvb-dash-mpd-size",
            Self::PeriodCount => "dvb-dash-period-count",
            Self::AdaptationSetCount => "dvb-dash-adaptation-set-count",
            Self::RepresentationCount => "dvb-dash-representation-count",
            Self::SegmentDurationMin => "dvb-dash-segment-duration-min",
            Self::SegmentDurationMax => "dvb-dash-segment-duration-max",
            Self::PeriodSegmentList => "dvb-dash-period-segment-list",
            Self::SegmentList => "dvb-dash-segment-list",
            Self::VideoMainRole => "dvb-dash-video-main-role",
            Self::XlinkOnRequest => "dvb-dash-xlink-on-request",
            Self::ContentType => "dvb-dash-content-type",
            Self::Switching => "dvb-dash-switching",
            Self::LiveAddressing => "dvb-dash-live-addressing",
            Self::OnDemandSwitching => "dvb-dash-on-demand-switching",
            Self::OnDemandAddressing => "dvb-dash-on-demand-addressing",
            Self::MimeType => "dvb-dash-mime-type",
            Self::RepresentationProfile => "dvb-dash-representation-profile",
            Self::AbsoluteBaseUrl => "dvb-dash-absolute-base-url",
            Self::AvailabilityTimeOffset => "dvb-dash-availability-time-offset",
            Self::LowLatencyServiceDescription => "dvb-dash-low-latency-service-description",
            Self::VideoRepresentationAttributes => "dvb-dash-video-representation-attributes",
            Self::VideoSar => "dvb-dash-video-sar",
            Self::VideoAdaptationSetAttributes => "dvb-dash-video-adaptation-set-attributes",
            Self::UtcTiming => "dvb-dash-utc-timing",
        }
    }

    /// The clause of ETSI TS 103 285 V1.4.1 the rule comes from.
    #[must_use]
    pub fn clause(&self) -> &'static str {
        match self {
            Self::MpdSize
            | Self::PeriodCount
            | Self::AdaptationSetCount
            | Self::RepresentationCount
            | Self::SegmentDurationMin
            | Self::SegmentDurationMax => "4.5",
            Self::PeriodSegmentList | Self::VideoMainRole => "4.2.2",
            Self::SegmentList => "4.1, 4.2.7, 4.2.8",
            Self::XlinkOnRequest => "4.1, 4.2.2",
            Self::ContentType => "4.2.4, 4.2.7",
            Self::Switching | Self::LiveAddressing => "4.2.4",
            Self::OnDemandSwitching => "4.2.7",
            Self::OnDemandAddressing => "4.2.7, 4.2.8",
            Self::MimeType | Self::RepresentationProfile => "4.2.5, 4.2.8",
            Self::AbsoluteBaseUrl => "4.2.4, 4.2.5",
            Self::AvailabilityTimeOffset | Self::LowLatencyServiceDescription => "4.2.9",
            Self::VideoRepresentationAttributes
            | Self::VideoSar
            | Self::VideoAdaptationSetAttributes => "4.4",
            Self::UtcTiming => "4.7.2",
        }
    }

    /// [`Severity::Error`] for a "shall", [`Severity::Warning`] for a
    /// "should", an exclusion, or a construct a player may ignore.
    #[must_use]
    pub fn severity(&self) -> Severity {
        match self {
            Self::MpdSize
            | Self::PeriodCount
            | Self::AdaptationSetCount
            | Self::RepresentationCount
            | Self::SegmentDurationMin
            | Self::SegmentDurationMax
            | Self::PeriodSegmentList
            | Self::VideoMainRole
            | Self::AvailabilityTimeOffset
            | Self::VideoRepresentationAttributes => Severity::Error,
            Self::SegmentList
            | Self::XlinkOnRequest
            | Self::ContentType
            | Self::Switching
            | Self::LiveAddressing
            | Self::OnDemandSwitching
            | Self::OnDemandAddressing
            | Self::MimeType
            | Self::RepresentationProfile
            | Self::AbsoluteBaseUrl
            | Self::LowLatencyServiceDescription
            | Self::VideoSar
            | Self::VideoAdaptationSetAttributes
            | Self::UtcTiming => Severity::Warning,
        }
    }
}
impl_spec_display!(DvbDashRule);

/// Whether the MPD claims a DVB DASH profile (clause 4.1).
#[must_use]
pub fn claims_dvb_dash(mpd: &Mpd) -> bool {
    mpd.profiles
        .iter()
        .any(|p| p == PROFILE_DVB_DASH_2014 || p == PROFILE_DVB_DASH_2017)
}

struct Sink<'r> {
    report: &'r mut Report,
}

impl Sink<'_> {
    fn push(&mut self, rule: DvbDashRule, at: usize, message: String) {
        self.report.push(Finding::new(
            rule.severity(),
            Location::new(at),
            rule.name(),
            alloc::format!(
                "{message} - ETSI TS 103 285 V1.4.1 clause {}",
                rule.clause()
            ),
        ));
    }
}

/// Apply the clause 4 rules to an MPD of `text_len` bytes.
pub(crate) fn check_dvb_dash(text_len: usize, mpd: &Mpd, report: &mut Report) {
    let mut sink = Sink { report };
    if text_len > MAX_MPD_BYTES {
        sink.push(
            DvbDashRule::MpdSize,
            1,
            alloc::format!("the MPD is {text_len} bytes, over {MAX_MPD_BYTES}"),
        );
    }
    if mpd.periods.len() > MAX_PERIODS {
        sink.push(
            DvbDashRule::PeriodCount,
            1,
            alloc::format!("{} Periods, over {MAX_PERIODS}", mpd.periods.len()),
        );
    }
    check_utc_timing(mpd, &mut sink);
    for (index, period) in mpd.periods.iter().enumerate() {
        check_period(mpd, period, index + 1, &mut sink);
    }
}

fn check_utc_timing(mpd: &Mpd, sink: &mut Sink<'_>) {
    let timed = mpd.kind == PresentationType::Dynamic || mpd.availability_start_time.is_some();
    let listed = mpd
        .utc_timings
        .iter()
        .any(|u| LISTED_UTC_SCHEMES.contains(&u.scheme));
    if timed && !listed {
        sink.push(
            DvbDashRule::UtcTiming,
            1,
            "the MPD is dynamic or has @availabilityStartTime but no UTCTiming of the ntp, http-head, http-xsdate, http-iso or http-ntp scheme".into(),
        );
    }
}

struct Scope<'a> {
    mpd: &'a Mpd,
    period: &'a Period,
    aset: &'a AdaptationSet,
    live: bool,
    label: String,
    at: usize,
}

fn check_period(mpd: &Mpd, period: &Period, at: usize, sink: &mut Sink<'_>) {
    let label = alloc::format!("Period '{}'", period.id.as_deref().unwrap_or("(unnamed)"));
    if period.adaptation_sets.len() > MAX_ADAPTATION_SETS {
        sink.push(
            DvbDashRule::AdaptationSetCount,
            at,
            alloc::format!(
                "{label} has {} AdaptationSets, over {MAX_ADAPTATION_SETS}",
                period.adaptation_sets.len()
            ),
        );
    }
    if period.segment.list.is_some() {
        sink.push(
            DvbDashRule::PeriodSegmentList,
            at,
            alloc::format!("{label} declares a SegmentList"),
        );
    }
    check_xlink(period.xlink.as_ref(), &label, at, sink);
    check_video_main_role(period, &label, at, sink);
    check_low_latency(mpd, period, &label, at, sink);
    let live = is_live(period);
    for (index, aset) in period.adaptation_sets.iter().enumerate() {
        let scope = Scope {
            mpd,
            period,
            aset,
            live,
            label: alloc::format!("{label} AdaptationSet {index}"),
            at,
        };
        check_adaptation_set(&scope, sink);
    }
}

fn check_video_main_role(period: &Period, label: &str, at: usize, sink: &mut Sink<'_>) {
    let videos: Vec<&AdaptationSet> = period
        .adaptation_sets
        .iter()
        .filter(|a| is_video(a))
        .collect();
    let has_main = videos.iter().any(|a| {
        a.roles
            .iter()
            .any(|r| r.scheme_id_uri == SCHEME_ROLE && r.value.as_deref() == Some(ROLE_MAIN))
    });
    if videos.len() > 1 && !has_main {
        sink.push(
            DvbDashRule::VideoMainRole,
            at,
            alloc::format!(
                "{label} has {} video AdaptationSets and none with Role {SCHEME_ROLE} '{ROLE_MAIN}'",
                videos.len()
            ),
        );
    }
}

/// Clause 4.2.9: chunked low latency content is signalled by a
/// SegmentTemplate with `@availabilityTimeComplete="false"`.
fn check_low_latency(mpd: &Mpd, period: &Period, label: &str, at: usize, sink: &mut Sink<'_>) {
    let chunked = period_layers(period)
        .filter_map(|layer| layer.template.as_ref())
        .any(|t| t.multi.base.availability_time_complete == Some(false));
    let described = mpd
        .service_descriptions
        .iter()
        .chain(&period.service_descriptions)
        .any(describes_low_latency);
    if chunked && !described {
        sink.push(
            DvbDashRule::LowLatencyServiceDescription,
            at,
            alloc::format!(
                "{label} carries chunked low latency segments but no MPD or Period ServiceDescription with at most one Latency and one PlaybackRate"
            ),
        );
    }
}

fn describes_low_latency(description: &ServiceDescription) -> bool {
    description.latencies.len() <= MAX_SERVICE_DESCRIPTION_ENTRIES
        && description.playback_rates.len() <= MAX_SERVICE_DESCRIPTION_ENTRIES
}

/// The segment information of the Period, every AdaptationSet and every
/// Representation in it.
fn period_layers(period: &Period) -> impl Iterator<Item = &broadcast_dash::SegmentLayer> {
    core::iter::once(&period.segment).chain(period.adaptation_sets.iter().flat_map(|a| {
        core::iter::once(&a.segment).chain(a.representations.iter().map(|r| &r.segment))
    }))
}

fn is_live(period: &Period) -> bool {
    period_layers(period).any(|layer| layer.template.is_some())
}

fn is_video(aset: &AdaptationSet) -> bool {
    aset.content_type.as_deref() == Some(CONTENT_TYPE_VIDEO)
}

fn is_audio_or_video(aset: &AdaptationSet) -> bool {
    is_video(aset) || aset.content_type.as_deref() == Some(CONTENT_TYPE_AUDIO)
}

fn check_adaptation_set(scope: &Scope<'_>, sink: &mut Sink<'_>) {
    let Scope {
        aset, label, at, ..
    } = scope;
    let at = *at;
    if aset.representations.len() > MAX_REPRESENTATIONS {
        sink.push(
            DvbDashRule::RepresentationCount,
            at,
            alloc::format!(
                "{label} has {} Representations, over {MAX_REPRESENTATIONS}",
                aset.representations.len()
            ),
        );
    }
    if aset.segment.list.is_some() {
        sink.push(
            DvbDashRule::SegmentList,
            at,
            alloc::format!("{label} declares a SegmentList"),
        );
    }
    check_xlink(aset.xlink.as_ref(), label, at, sink);
    if aset.content_type.is_none() {
        sink.push(
            DvbDashRule::ContentType,
            at,
            alloc::format!("{label} has no @contentType"),
        );
    }
    if scope.live {
        check_base_urls(&aset.base_urls, label, at, sink);
        check_switching(scope, sink);
        check_live_addressing(scope, sink);
    } else {
        check_on_demand_switching(scope, sink);
    }
    if is_video(aset) {
        check_video_adaptation_set(aset, label, at, sink);
    }
    let mut inherited_checked = false;
    for repr in &aset.representations {
        let repr_label = alloc::format!("{label} Representation '{}'", repr.id);
        check_representation(scope, repr, &repr_label, sink);
        if repr.segment.template.is_some() {
            check_template(scope, repr, &repr_label, sink);
        } else if !inherited_checked {
            inherited_checked = true;
            check_template(scope, repr, label, sink);
        }
    }
}

fn check_xlink(link: Option<&Xlink>, label: &str, at: usize, sink: &mut Sink<'_>) {
    if link.is_some_and(|l| l.actuate == Actuate::OnRequest) {
        sink.push(
            DvbDashRule::XlinkOnRequest,
            at,
            alloc::format!("{label} is an xlink resolved on request"),
        );
    }
}

fn check_base_urls(urls: &[BaseUrl], label: &str, at: usize, sink: &mut Sink<'_>) {
    for base in urls.iter().filter(|b| url::Url::parse(&b.url).is_ok()) {
        sink.push(
            DvbDashRule::AbsoluteBaseUrl,
            at,
            alloc::format!("{label} has the absolute BaseURL '{}'", base.url),
        );
    }
}

fn is_switchable_sap(sap: Option<u8>) -> bool {
    sap.is_some_and(|sap| SWITCHABLE_SAP_TYPES.contains(&sap))
}

fn check_switching(scope: &Scope<'_>, sink: &mut Sink<'_>) {
    let aset = scope.aset;
    if aset.representations.len() <= 1 {
        return;
    }
    let mut unmet: Vec<&str> = Vec::new();
    if !aset.segment_alignment {
        unmet.push("@segmentAlignment is not true");
    }
    if !is_switchable_sap(aset.start_with_sap) {
        unmet.push("@startWithSAP is not 1 or 2");
    }
    if scope.mpd.kind != PresentationType::Static && scope.mpd.max_segment_duration.is_none() {
        unmet.push("the dynamic MPD has no @maxSegmentDuration");
    }
    report_unmet(DvbDashRule::Switching, scope, &unmet, sink);
}

fn check_on_demand_switching(scope: &Scope<'_>, sink: &mut Sink<'_>) {
    let aset = scope.aset;
    if aset.representations.len() <= 1 {
        return;
    }
    let mut unmet: Vec<&str> = Vec::new();
    if !aset.subsegment_alignment {
        unmet.push("@subsegmentAlignment is not true");
    }
    if !is_switchable_sap(aset.subsegment_starts_with_sap) {
        unmet.push("@subsegmentStartsWithSAP is not 1 or 2");
    }
    report_unmet(DvbDashRule::OnDemandSwitching, scope, &unmet, sink);
}

fn report_unmet(rule: DvbDashRule, scope: &Scope<'_>, unmet: &[&str], sink: &mut Sink<'_>) {
    if !unmet.is_empty() {
        sink.push(
            rule,
            scope.at,
            alloc::format!(
                "{} has {} Representations but {}",
                scope.label,
                scope.aset.representations.len(),
                unmet.join(", ")
            ),
        );
    }
}

fn check_live_addressing(scope: &Scope<'_>, sink: &mut Sink<'_>) {
    let aset = scope.aset;
    let templated = aset.segment.template.is_some()
        || aset
            .representations
            .iter()
            .all(|r| r.segment.template.is_some());
    if !templated {
        sink.push(
            DvbDashRule::LiveAddressing,
            scope.at,
            alloc::format!(
                "{} is in a live Period but has no SegmentTemplate on itself or on every Representation",
                scope.label
            ),
        );
    }
}

fn check_video_adaptation_set(aset: &AdaptationSet, label: &str, at: usize, sink: &mut Sink<'_>) {
    let mut missing: Vec<&str> = Vec::new();
    if aset.max_width.is_none() && aset.common.width.is_none() {
        missing.push("@maxWidth (or @width)");
    }
    if aset.max_height.is_none() && aset.common.height.is_none() {
        missing.push("@maxHeight (or @height)");
    }
    if aset.max_frame_rate.is_none() && aset.common.frame_rate.is_none() {
        missing.push("@maxFrameRate (or @frameRate)");
    }
    if aset.par.is_none() {
        missing.push("@par");
    }
    if !missing.is_empty() {
        sink.push(
            DvbDashRule::VideoAdaptationSetAttributes,
            at,
            alloc::format!("video {label} lacks {}", missing.join(", ")),
        );
    }
}

fn check_representation(
    scope: &Scope<'_>,
    repr: &Representation,
    label: &str,
    sink: &mut Sink<'_>,
) {
    let aset = scope.aset;
    let at = scope.at;
    if repr.segment.list.is_some() {
        sink.push(
            DvbDashRule::SegmentList,
            at,
            alloc::format!("{label} declares a SegmentList"),
        );
    }
    if scope.live {
        check_base_urls(&repr.base_urls, label, at, sink);
    } else {
        check_on_demand_addressing(scope, repr, label, sink);
    }
    check_mime_type(aset, repr, label, at, sink);
    check_profile(scope, repr, label, sink);
    if is_video(aset) {
        check_video_representation(aset, repr, label, at, sink);
    }
}

fn check_on_demand_addressing(
    scope: &Scope<'_>,
    repr: &Representation,
    label: &str,
    sink: &mut Sink<'_>,
) {
    let mut missing: Vec<&str> = Vec::new();
    if repr.base_urls.is_empty() {
        missing.push("a BaseURL");
    }
    if let Ok(SegmentInfo::Base(base)) = resolve_segment_info(scope.period, scope.aset, repr)
        && base.index_range.is_none()
    {
        missing.push("SegmentBase@indexRange");
    }
    if !missing.is_empty() {
        sink.push(
            DvbDashRule::OnDemandAddressing,
            scope.at,
            alloc::format!(
                "{label} is in an On Demand Period but has no {}",
                missing.join(" and no ")
            ),
        );
    }
}

fn check_mime_type(
    aset: &AdaptationSet,
    repr: &Representation,
    label: &str,
    at: usize,
    sink: &mut Sink<'_>,
) {
    let Some(mime) = repr
        .common
        .mime_type
        .as_deref()
        .or(aset.common.mime_type.as_deref())
    else {
        return;
    };
    let processed = MP4_MIME_TYPES.iter().any(|m| {
        mime.get(..m.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(m))
    });
    if !processed {
        sink.push(
            DvbDashRule::MimeType,
            at,
            alloc::format!(
                "{label} has @mimeType '{mime}', not video, audio, application or text /mp4"
            ),
        );
    }
}

fn check_profile(scope: &Scope<'_>, repr: &Representation, label: &str, sink: &mut Sink<'_>) {
    let wanted = if scope.live {
        PROFILE_EXT_LIVE
    } else {
        PROFILE_EXT_ON_DEMAND
    };
    let declared = repr
        .common
        .profiles
        .as_deref()
        .or(scope.aset.common.profiles.as_deref());
    let inferred = match declared {
        Some(list) => list.split(',').any(|p| p.trim() == wanted),
        None => scope.mpd.profiles.iter().any(|p| p == wanted),
    };
    if !inferred {
        sink.push(
            DvbDashRule::RepresentationProfile,
            scope.at,
            alloc::format!("{label} is not inferred to have @profiles '{wanted}'"),
        );
    }
}

fn check_video_representation(
    aset: &AdaptationSet,
    repr: &Representation,
    label: &str,
    at: usize,
    sink: &mut Sink<'_>,
) {
    let mut missing: Vec<&str> = Vec::new();
    if repr.common.width.is_none() && aset.common.width.is_none() {
        missing.push("@width");
    }
    if repr.common.height.is_none() && aset.common.height.is_none() {
        missing.push("@height");
    }
    if repr.common.frame_rate.is_none() && aset.common.frame_rate.is_none() {
        missing.push("@frameRate");
    }
    if !missing.is_empty() {
        sink.push(
            DvbDashRule::VideoRepresentationAttributes,
            at,
            alloc::format!(
                "video {label} has no {} on itself or its AdaptationSet",
                missing.join(", ")
            ),
        );
    }
    if repr.common.sar.is_none() && aset.common.sar.is_none() {
        sink.push(
            DvbDashRule::VideoSar,
            at,
            alloc::format!("video {label} has no @sar on itself or its AdaptationSet"),
        );
    }
}

/// The template checks of the SegmentTemplate `repr` resolves to, reported
/// under `label`.
fn check_template(scope: &Scope<'_>, repr: &Representation, label: &str, sink: &mut Sink<'_>) {
    let Ok(SegmentInfo::Template(info)) = resolve_segment_info(scope.period, scope.aset, repr)
    else {
        return;
    };
    let bounded_above = is_audio_or_video(scope.aset) && !subsegments_signalled(scope.mpd, &info);
    let period = period_duration(scope.mpd, scope.period);
    check_segment_durations(&info, period, bounded_above, label, scope.at, sink);
    check_availability_time_offset(&info, label, scope.at, sink);
}

/// Clause 4.5: subsegments signalled in the MPD.
fn subsegments_signalled(mpd: &Mpd, info: &TemplateInfo) -> bool {
    let base = &info.multi.base;
    mpd.max_subsegment_duration.is_some()
        || info.index.is_some()
        || base.representation_index.is_some()
        || base.index_range.is_some()
}

/// The Period's duration, when the MPD states it: `Period@duration`, or the
/// presentation duration of a single-Period MPD less the Period's start.
fn period_duration(mpd: &Mpd, period: &Period) -> Option<Duration> {
    period.duration.or_else(|| {
        let single = mpd.periods.len() == 1;
        let total = mpd.media_presentation_duration.filter(|_| single)?;
        Some(total.saturating_sub(period.start.unwrap_or_default()))
    })
}

/// Every segment duration of a template, with whether it may be the last
/// segment of its Period.
fn segment_durations(info: &TemplateInfo, period: Option<Duration>) -> Vec<(u64, bool)> {
    let multi = &info.multi;
    match &multi.timeline {
        Some(timeline) => {
            let last = timeline.entries.len().saturating_sub(1);
            timeline
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, s)| Some((s.d?, i == last && s.r == 0)))
                .collect()
        }
        None => multi
            .duration
            .map(|d| {
                let segment = to_duration(d, multi.timescale, Rounding::Floor);
                (d, period.is_some_and(|p| p <= segment))
            })
            .into_iter()
            .collect(),
    }
}

fn check_segment_durations(
    info: &TemplateInfo,
    period: Option<Duration>,
    bounded_above: bool,
    label: &str,
    at: usize,
    sink: &mut Sink<'_>,
) {
    let timescale = info.multi.timescale;
    for (ticks, may_be_last) in segment_durations(info, period) {
        let duration = to_duration(ticks, timescale, Rounding::Floor);
        if duration < MIN_SEGMENT_DURATION && !may_be_last {
            sink.push(
                DvbDashRule::SegmentDurationMin,
                at,
                alloc::format!(
                    "{label} has a {} segment, under {} ms",
                    seconds(ticks, timescale),
                    MIN_SEGMENT_DURATION.as_millis()
                ),
            );
        }
        if bounded_above && duration > MAX_SEGMENT_DURATION {
            sink.push(
                DvbDashRule::SegmentDurationMax,
                at,
                alloc::format!(
                    "{label} has a {} segment, over {} s, and the MPD signals no subsegments (MPD@maxSubsegmentDuration, SegmentTemplate@index, RepresentationIndex)",
                    seconds(ticks, timescale),
                    MAX_SEGMENT_DURATION.as_secs()
                ),
            );
        }
    }
}

fn check_availability_time_offset(
    info: &TemplateInfo,
    label: &str,
    at: usize,
    sink: &mut Sink<'_>,
) {
    let multi = &info.multi;
    let (Some(offset), Some(ticks)) = (multi.base.availability_time_offset, multi.duration) else {
        return;
    };
    let segment = ticks as f64 / f64::from(multi.timescale.get());
    if offset > segment {
        let offset = if offset.is_infinite() {
            String::from("INF (valid in ISO/IEC 23009-1, never within a DVB-DASH segment)")
        } else {
            alloc::format!("{offset} s")
        };
        sink.push(
            DvbDashRule::AvailabilityTimeOffset,
            at,
            alloc::format!(
                "{label} has @availabilityTimeOffset {offset}, over its {} segment",
                seconds(ticks, multi.timescale)
            ),
        );
    }
}

fn seconds(ticks: u64, timescale: Timescale) -> String {
    alloc::format!("{ticks}/{} s", timescale.get())
}
