//! `DashConfig`: the DASH-specific knobs of a client session.
//!
//! `docs/dash-runtime/DESIGN.md` 6.4 (fields and defaults), 3.2-3.4 (clock
//! ladder), 5.2 (refresh floor), 5.4 (early-request cadence), D9 (LL-DASH) and
//! 10.2 R3 (cross-origin restriction). Pure data: nothing here reads a clock.
//! Every span is a [`Duration`]; a deadline built from one is `None` (never
//! fires) past the end of the clock rather than clamped to it.

use core::time::Duration;

use broadcast_core::impl_spec_display;
use thiserror::Error;

/// Which clock source the ladder tries first for a dynamic MPD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DashClockPolicy {
    /// `UTCTiming`, then the host clock, then the MPD response `Date`.
    #[default]
    Auto,
    /// The host clock first (a host with a trusted NTP clock saves the round
    /// trip), then `UTCTiming`, then the MPD response `Date`.
    PreferHost,
}

impl DashClockPolicy {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PreferHost => "prefer_host",
        }
    }
}
impl_spec_display!(DashClockPolicy);

/// A [`DashConfig`] field no client can run with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid dash config: {field}")]
pub struct DashConfigError {
    /// The offending field name.
    pub field: &'static str,
}

/// DASH-specific configuration. The knobs shared with every segment-pull
/// source (redirects, headers, cookies, backoff, in-flight window, body caps,
/// playout, timeline-jump detection) stay on the session's own config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DashConfig {
    /// Clock ladder order, see [`DashClockPolicy`].
    pub clock_policy: DashClockPolicy,
    /// Time one `UTCTiming` request may take; must be non-zero.
    pub utc_timeout: Duration,
    /// Total wait for a `UTCTiming` sample before the ladder falls through;
    /// must be non-zero and not shorter than [`DashConfig::utc_timeout`] (a
    /// wait that ends before one request can time out would never let the
    /// first request finish).
    pub utc_wait: Duration,
    /// Longest round trip a `UTCTiming` sample may have; a slower exchange is
    /// discarded. Must be non-zero.
    pub utc_max_rtt: Duration,
    /// Age after which a same-source clock anchor is replaced by any new
    /// sample of that source; must be non-zero. `None` never re-syncs on age.
    pub utc_resync: Option<Duration>,
    /// Error bar reported with a clock taken from the host. `ZERO` claims an
    /// exact host clock.
    pub host_clock_uncertainty: Duration,
    /// Override of the presentation delay a live join keeps behind the live
    /// edge. `None` derives it from the MPD. `Some(ZERO)` joins at the edge.
    pub live_delay: Option<Duration>,
    /// Added to a segment's availability start before it is requested.
    /// `ZERO` requests at the availability start.
    pub availability_margin: Duration,
    /// First retry delay for a segment requested before it exists; must be
    /// non-zero. The delay doubles up to [`DashConfig::early_retry_cap`].
    pub early_retry: Duration,
    /// Ceiling of the early-request delay; a value below
    /// [`DashConfig::early_retry`] behaves as that value.
    pub early_retry_cap: Duration,
    /// Window after a segment's availability start in which a 404, 410 or
    /// 425 still means "too early". `ZERO` treats every such response after
    /// the start as a missing segment.
    pub early_grace: Duration,
    /// Floor under the MPD refresh interval; must be non-zero so
    /// `minimumUpdatePeriod="PT0S"` cannot become a request storm.
    pub min_mpd_refresh: Duration,
    /// Request low-latency segments at `availabilityTimeOffset` earlier than
    /// their complete-segment time. Delivery stays whole-segment.
    pub use_availability_time_offset: bool,
    /// `false` fails any MPD-derived URL (BaseURL, segment, `UTCTiming`)
    /// whose origin differs from the MPD's, for server-side pulls.
    pub cross_origin_urls: bool,
    /// `false` (the default) refuses an `http` URL named by, or redirected to from, an `https`
    /// MPD (BaseURL, segment, `Location`, `UTCTiming`, final URL), as HLS and Smooth do.
    pub allow_scheme_downgrade: bool,
    /// A missing last segment shorter than this is the tail a muxer declared
    /// past the media, not a lost segment.
    pub missing_tail_max: Duration,
    /// Consecutive failures on one BaseURL alternate before the next is used
    /// (ETSI TS 103 285 10.8.2); must be non-zero.
    pub rotate_after_failures: u32,
    /// Delivered resources remembered to answer a second delivery with
    /// `DuplicateResource`; older ones are forgotten so a long live session
    /// stays bounded. Must be non-zero.
    pub max_remembered_done: usize,
    /// The segment-addressing bounds; both must be non-zero.
    pub address: crate::limits::AddressBounds,
    /// Largest `UTCTiming` response body read; must be non-zero.
    pub utc_max_body_bytes: usize,
    /// Resolution credited to an NTP timestamp read over HTTP
    /// (`urn:mpeg:dash:utc:http-ntp:2014`), added to the sample's uncertainty.
    pub http_ntp_resolution: Duration,
    /// Fewest time between two forced re-looks at the UTC clock after a
    /// segment error (23009-1 A.7).
    pub forced_resync_min_gap: Duration,
}

/// The MPD reader's bounds for each profile: a document within the caller's
/// byte cap has no count, depth or attribute longer than its length.
const PULL_MPD_LIMITS: [broadcast_dash::limits::Limits; 4] = [
    broadcast_dash::limits::Limits {
        max_bytes: 1 << 20,
        max_depth: 16,
        max_elements: 1 << 14,
        max_attribute_bytes: 1 << 14,
        max_attributes: 32,
        max_periods: 64,
        max_adaptation_sets: 256,
        max_representations: 1024,
        max_timeline_entries: 4096,
        max_base_urls: 64,
        max_segment_urls: 4096,
    },
    broadcast_dash::limits::Limits {
        max_bytes: 4 << 20,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 64 << 10,
        max_attributes: 128,
        max_periods: 256,
        max_adaptation_sets: 1024,
        max_representations: 4096,
        max_timeline_entries: 65 << 10,
        max_base_urls: 256,
        max_segment_urls: 65 << 10,
    },
    broadcast_dash::limits::Limits {
        max_bytes: 16 << 20,
        max_depth: 64,
        max_elements: 400_000,
        max_attribute_bytes: 256 << 10,
        max_attributes: 512,
        max_periods: 1024,
        max_adaptation_sets: 4096,
        max_representations: 16 << 10,
        max_timeline_entries: 1 << 20,
        max_base_urls: 1024,
        max_segment_urls: 1 << 20,
    },
    broadcast_dash::limits::Limits {
        max_bytes: 64 << 20,
        max_depth: 128,
        max_elements: 2 << 20,
        max_attribute_bytes: 1 << 20,
        max_attributes: 2048,
        max_periods: 4096,
        max_adaptation_sets: 16 << 10,
        max_representations: 65 << 10,
        max_timeline_entries: 4 << 20,
        max_base_urls: 4096,
        max_segment_urls: 4 << 20,
    },
];

/// The ISO BMFF reader's bounds for each profile, sized for the init and
/// segment bodies a player of that class accepts.
const PULL_ISOBMFF_LIMITS: [isobmff::Limits; 4] = [
    isobmff::Limits {
        max_depth: 8,
        max_moov_bytes: 4 << 20,
        max_samples_per_track: 1 << 16,
        max_sample_bytes: 4 << 20,
        max_fragment_bytes: 4 << 20,
        max_metadata_item_bytes: 1 << 20,
        max_items: 1 << 12,
        max_properties: 1 << 12,
        max_references: 1 << 12,
        max_fragment_samples: 1 << 16,
        max_item_ranges: 1 << 12,
        max_zero_width_trun_samples: 1 << 14,
        max_remembered_indexes: 8,
        max_carried_box_bytes: 0,
        max_resync_scan_bytes: 1 << 20,
        max_mdat_ranges_per_fragment: 1 << 12,
        max_top_level_boxes: 1 << 14,
    },
    isobmff::Limits {
        max_depth: 16,
        max_moov_bytes: 32 << 20,
        max_samples_per_track: 1 << 20,
        max_sample_bytes: 16 << 20,
        max_fragment_bytes: 16 << 20,
        max_metadata_item_bytes: 4 << 20,
        max_items: 1 << 16,
        max_properties: 1 << 16,
        max_references: 1 << 16,
        max_fragment_samples: 1 << 20,
        max_item_ranges: 1 << 16,
        max_zero_width_trun_samples: 1 << 16,
        max_remembered_indexes: 16,
        max_carried_box_bytes: 0,
        max_resync_scan_bytes: 4 << 20,
        max_mdat_ranges_per_fragment: 1 << 14,
        max_top_level_boxes: 1 << 16,
    },
    isobmff::Limits {
        max_depth: 16,
        max_moov_bytes: 256 << 20,
        max_samples_per_track: 50_000_000,
        max_sample_bytes: 64 << 20,
        max_fragment_bytes: 64 << 20,
        max_metadata_item_bytes: 16 << 20,
        max_items: 1 << 20,
        max_properties: 1 << 20,
        max_references: 1 << 20,
        max_fragment_samples: 8 << 20,
        max_item_ranges: 1 << 20,
        max_zero_width_trun_samples: 1 << 20,
        max_remembered_indexes: 16,
        max_carried_box_bytes: 0,
        max_resync_scan_bytes: 16 << 20,
        max_mdat_ranges_per_fragment: 1 << 16,
        max_top_level_boxes: 1 << 20,
    },
    isobmff::Limits {
        max_depth: 32,
        max_moov_bytes: 512 << 20,
        max_samples_per_track: 100_000_000,
        max_sample_bytes: 256 << 20,
        max_fragment_bytes: 256 << 20,
        max_metadata_item_bytes: 64 << 20,
        max_items: 4 << 20,
        max_properties: 4 << 20,
        max_references: 4 << 20,
        max_fragment_samples: 32 << 20,
        max_item_ranges: 4 << 20,
        max_zero_width_trun_samples: 4 << 20,
        max_remembered_indexes: 64,
        max_carried_box_bytes: 0,
        max_resync_scan_bytes: 64 << 20,
        max_mdat_ranges_per_fragment: 1 << 18,
        max_top_level_boxes: 4 << 20,
    },
];

/// The profile's index into the per-profile bound arrays above.
fn profile_index(profile: broadcast_core::Profile) -> usize {
    broadcast_core::Profile::ALL
        .iter()
        .position(|p| *p == profile)
        .unwrap_or(0)
}

/// Embedded: the caller's `utc_timeout`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_UTC_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: the caller's `utc_timeout`.
const DASH_TIMINGS_UTC_TIMEOUT_DEVICE: Duration = Duration::from_secs(2);
/// Server: the caller's `utc_timeout`.
const DASH_TIMINGS_UTC_TIMEOUT_SERVER: Duration = Duration::from_secs(2);
/// Headend: the caller's `utc_timeout`.
const DASH_TIMINGS_UTC_TIMEOUT_HEADEND: Duration = Duration::from_secs(2);

/// Embedded: the caller's `utc_wait`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_UTC_WAIT_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: the caller's `utc_wait`.
const DASH_TIMINGS_UTC_WAIT_DEVICE: Duration = Duration::from_secs(5);
/// Server: the caller's `utc_wait`.
const DASH_TIMINGS_UTC_WAIT_SERVER: Duration = Duration::from_secs(5);
/// Headend: the caller's `utc_wait`.
const DASH_TIMINGS_UTC_WAIT_HEADEND: Duration = Duration::from_secs(5);

/// Embedded: the caller's `utc_max_rtt`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_UTC_MAX_RTT_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: the caller's `utc_max_rtt`.
const DASH_TIMINGS_UTC_MAX_RTT_DEVICE: Duration = Duration::from_secs(2);
/// Server: the caller's `utc_max_rtt`.
const DASH_TIMINGS_UTC_MAX_RTT_SERVER: Duration = Duration::from_secs(2);
/// Headend: the caller's `utc_max_rtt`.
const DASH_TIMINGS_UTC_MAX_RTT_HEADEND: Duration = Duration::from_secs(2);

/// Embedded: the caller's `utc_resync`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_UTC_RESYNC_EMBEDDED: Option<Duration> = Some(Duration::from_secs(300));
/// Device: the caller's `utc_resync`.
const DASH_TIMINGS_UTC_RESYNC_DEVICE: Option<Duration> = Some(Duration::from_secs(600));
/// Server: the caller's `utc_resync`.
const DASH_TIMINGS_UTC_RESYNC_SERVER: Option<Duration> = Some(Duration::from_secs(600));
/// Headend: the caller's `utc_resync`.
const DASH_TIMINGS_UTC_RESYNC_HEADEND: Option<Duration> = Some(Duration::from_secs(600));

/// Embedded: the caller's `host_clock_uncertainty`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_EMBEDDED: Duration = Duration::from_millis(100);
/// Device: the caller's `host_clock_uncertainty`.
const DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_DEVICE: Duration = Duration::from_millis(500);
/// Server: the caller's `host_clock_uncertainty`.
const DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_SERVER: Duration = Duration::from_millis(500);
/// Headend: the caller's `host_clock_uncertainty`.
const DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_HEADEND: Duration = Duration::from_millis(500);

/// Embedded: the caller's `availability_margin`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_AVAILABILITY_MARGIN_EMBEDDED: Duration = Duration::ZERO;
/// Device: the caller's `availability_margin`.
const DASH_TIMINGS_AVAILABILITY_MARGIN_DEVICE: Duration = Duration::ZERO;
/// Server: the caller's `availability_margin`.
const DASH_TIMINGS_AVAILABILITY_MARGIN_SERVER: Duration = Duration::ZERO;
/// Headend: the caller's `availability_margin`.
const DASH_TIMINGS_AVAILABILITY_MARGIN_HEADEND: Duration = Duration::ZERO;

/// Embedded: the caller's `early_retry`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_EARLY_RETRY_EMBEDDED: Duration = Duration::from_millis(100);
/// Device: the caller's `early_retry`.
const DASH_TIMINGS_EARLY_RETRY_DEVICE: Duration = Duration::from_millis(250);
/// Server: the caller's `early_retry`.
const DASH_TIMINGS_EARLY_RETRY_SERVER: Duration = Duration::from_millis(250);
/// Headend: the caller's `early_retry`.
const DASH_TIMINGS_EARLY_RETRY_HEADEND: Duration = Duration::from_millis(250);

/// Embedded: the caller's `early_retry_cap`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_EARLY_RETRY_CAP_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: the caller's `early_retry_cap`.
const DASH_TIMINGS_EARLY_RETRY_CAP_DEVICE: Duration = Duration::from_secs(1);
/// Server: the caller's `early_retry_cap`.
const DASH_TIMINGS_EARLY_RETRY_CAP_SERVER: Duration = Duration::from_secs(1);
/// Headend: the caller's `early_retry_cap`.
const DASH_TIMINGS_EARLY_RETRY_CAP_HEADEND: Duration = Duration::from_secs(1);

/// Embedded: the caller's `early_grace`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_EARLY_GRACE_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: the caller's `early_grace`.
const DASH_TIMINGS_EARLY_GRACE_DEVICE: Duration = Duration::from_secs(1);
/// Server: the caller's `early_grace`.
const DASH_TIMINGS_EARLY_GRACE_SERVER: Duration = Duration::from_secs(1);
/// Headend: the caller's `early_grace`.
const DASH_TIMINGS_EARLY_GRACE_HEADEND: Duration = Duration::from_secs(1);

/// Embedded: the caller's `min_mpd_refresh`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_MIN_MPD_REFRESH_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: the caller's `min_mpd_refresh`.
const DASH_TIMINGS_MIN_MPD_REFRESH_DEVICE: Duration = Duration::from_secs(1);
/// Server: the caller's `min_mpd_refresh`.
const DASH_TIMINGS_MIN_MPD_REFRESH_SERVER: Duration = Duration::from_secs(1);
/// Headend: the caller's `min_mpd_refresh`.
const DASH_TIMINGS_MIN_MPD_REFRESH_HEADEND: Duration = Duration::from_secs(1);

/// Embedded: the caller's `missing_tail_max`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_MISSING_TAIL_MAX_EMBEDDED: Duration = Duration::from_millis(20);
/// Device: the caller's `missing_tail_max`.
const DASH_TIMINGS_MISSING_TAIL_MAX_DEVICE: Duration = Duration::from_millis(50);
/// Server: the caller's `missing_tail_max`.
const DASH_TIMINGS_MISSING_TAIL_MAX_SERVER: Duration = Duration::from_millis(50);
/// Headend: the caller's `missing_tail_max`.
const DASH_TIMINGS_MISSING_TAIL_MAX_HEADEND: Duration = Duration::from_millis(50);

/// Embedded: the caller's `forced_resync_min_gap`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: the caller's `forced_resync_min_gap`.
const DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_DEVICE: Duration = Duration::from_secs(30);
/// Server: the caller's `forced_resync_min_gap`.
const DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_SERVER: Duration = Duration::from_secs(30);
/// Headend: the caller's `forced_resync_min_gap`.
const DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_HEADEND: Duration = Duration::from_secs(30);

/// Embedded: the caller's `http_ntp_resolution`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_TIMINGS_HTTP_NTP_RESOLUTION_EMBEDDED: Duration = Duration::from_millis(1);
/// Device: the caller's `http_ntp_resolution`.
const DASH_TIMINGS_HTTP_NTP_RESOLUTION_DEVICE: Duration = Duration::from_millis(1);
/// Server: the caller's `http_ntp_resolution`.
const DASH_TIMINGS_HTTP_NTP_RESOLUTION_SERVER: Duration = Duration::from_millis(1);
/// Headend: the caller's `http_ntp_resolution`.
const DASH_TIMINGS_HTTP_NTP_RESOLUTION_HEADEND: Duration = Duration::from_millis(1);

/// Embedded: the caller's `rotate_after_failures`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_BOUNDS_ROTATE_AFTER_FAILURES_EMBEDDED: u32 = 2;
/// Device: the caller's `rotate_after_failures`.
const DASH_BOUNDS_ROTATE_AFTER_FAILURES_DEVICE: u32 = 2;
/// Server: the caller's `rotate_after_failures`.
const DASH_BOUNDS_ROTATE_AFTER_FAILURES_SERVER: u32 = 2;
/// Headend: the caller's `rotate_after_failures`.
const DASH_BOUNDS_ROTATE_AFTER_FAILURES_HEADEND: u32 = 4;

/// Embedded: the caller's `max_remembered_done`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_BOUNDS_MAX_REMEMBERED_DONE_EMBEDDED: usize = 256;
/// Device: the caller's `max_remembered_done`.
const DASH_BOUNDS_MAX_REMEMBERED_DONE_DEVICE: usize = 1024;
/// Server: the caller's `max_remembered_done`.
const DASH_BOUNDS_MAX_REMEMBERED_DONE_SERVER: usize = 4096;
/// Headend: the caller's `max_remembered_done`.
const DASH_BOUNDS_MAX_REMEMBERED_DONE_HEADEND: usize = 16 << 10;

/// Embedded: the caller's `utc_max_body_bytes`. Provisional until measured on armv7/wasm32 (#4766).
const DASH_BOUNDS_UTC_MAX_BODY_BYTES_EMBEDDED: usize = 1024;
/// Device: the caller's `utc_max_body_bytes`.
const DASH_BOUNDS_UTC_MAX_BODY_BYTES_DEVICE: usize = 4096;
/// Server: the caller's `utc_max_body_bytes`.
const DASH_BOUNDS_UTC_MAX_BODY_BYTES_SERVER: usize = 4096;
/// Headend: the caller's `utc_max_body_bytes`.
const DASH_BOUNDS_UTC_MAX_BODY_BYTES_HEADEND: usize = 16 << 10;

/// Embedded: the caller's `max_segment_bytes`. Provisional until measured on armv7/wasm32 (#4766).
const PULL_MAX_SEGMENT_BYTES_EMBEDDED: usize = 4 << 20;
/// Device: the caller's `max_segment_bytes`.
const PULL_MAX_SEGMENT_BYTES_DEVICE: usize = 16 << 20;
/// Server: the caller's `max_segment_bytes`.
const PULL_MAX_SEGMENT_BYTES_SERVER: usize = 64 << 20;
/// Headend: the caller's `max_segment_bytes`.
const PULL_MAX_SEGMENT_BYTES_HEADEND: usize = 256 << 20;

/// Embedded: the caller's `max_inflight_segments`. Provisional until measured on armv7/wasm32 (#4766).
const PULL_MAX_INFLIGHT_SEGMENTS_EMBEDDED: usize = 1;
/// Device: the caller's `max_inflight_segments`.
const PULL_MAX_INFLIGHT_SEGMENTS_DEVICE: usize = 2;
/// Server: the caller's `max_inflight_segments`.
const PULL_MAX_INFLIGHT_SEGMENTS_SERVER: usize = 4;
/// Headend: the caller's `max_inflight_segments`.
const PULL_MAX_INFLIGHT_SEGMENTS_HEADEND: usize = 16;

/// Embedded: the caller's `max_segment_failures`. Provisional until measured on armv7/wasm32 (#4766).
const PULL_MAX_SEGMENT_FAILURES_EMBEDDED: u32 = 2;
/// Device: the caller's `max_segment_failures`.
const PULL_MAX_SEGMENT_FAILURES_DEVICE: u32 = 4;
/// Server: the caller's `max_segment_failures`.
const PULL_MAX_SEGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: the caller's `max_segment_failures`.
const PULL_MAX_SEGMENT_FAILURES_HEADEND: u32 = 16;

/// Embedded: the caller's `max_init_failures`. Provisional until measured on armv7/wasm32 (#4766).
const PULL_MAX_INIT_FAILURES_EMBEDDED: u32 = 2;
/// Device: the caller's `max_init_failures`.
const PULL_MAX_INIT_FAILURES_DEVICE: u32 = 4;
/// Server: the caller's `max_init_failures`.
const PULL_MAX_INIT_FAILURES_SERVER: u32 = 8;
/// Headend: the caller's `max_init_failures`.
const PULL_MAX_INIT_FAILURES_HEADEND: u32 = 16;

/// The spans a [`DashConfig`] runs on, all the caller's: the library supplies none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DashTimings {
    /// See [`DashConfig::utc_timeout`].
    pub utc_timeout: Duration,
    /// See [`DashConfig::utc_wait`].
    pub utc_wait: Duration,
    /// See [`DashConfig::utc_max_rtt`].
    pub utc_max_rtt: Duration,
    /// See [`DashConfig::utc_resync`].
    pub utc_resync: Option<Duration>,
    /// See [`DashConfig::host_clock_uncertainty`].
    pub host_clock_uncertainty: Duration,
    /// See [`DashConfig::availability_margin`].
    pub availability_margin: Duration,
    /// See [`DashConfig::early_retry`].
    pub early_retry: Duration,
    /// See [`DashConfig::early_retry_cap`].
    pub early_retry_cap: Duration,
    /// See [`DashConfig::early_grace`].
    pub early_grace: Duration,
    /// See [`DashConfig::min_mpd_refresh`].
    pub min_mpd_refresh: Duration,
    /// See [`DashConfig::missing_tail_max`].
    pub missing_tail_max: Duration,
    /// See [`DashConfig::http_ntp_resolution`].
    pub http_ntp_resolution: Duration,
    /// See [`DashConfig::forced_resync_min_gap`].
    pub forced_resync_min_gap: Duration,
}

impl DashTimings {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            utc_timeout: profile.select(
                DASH_TIMINGS_UTC_TIMEOUT_EMBEDDED,
                DASH_TIMINGS_UTC_TIMEOUT_DEVICE,
                DASH_TIMINGS_UTC_TIMEOUT_SERVER,
                DASH_TIMINGS_UTC_TIMEOUT_HEADEND,
            ),
            utc_wait: profile.select(
                DASH_TIMINGS_UTC_WAIT_EMBEDDED,
                DASH_TIMINGS_UTC_WAIT_DEVICE,
                DASH_TIMINGS_UTC_WAIT_SERVER,
                DASH_TIMINGS_UTC_WAIT_HEADEND,
            ),
            utc_max_rtt: profile.select(
                DASH_TIMINGS_UTC_MAX_RTT_EMBEDDED,
                DASH_TIMINGS_UTC_MAX_RTT_DEVICE,
                DASH_TIMINGS_UTC_MAX_RTT_SERVER,
                DASH_TIMINGS_UTC_MAX_RTT_HEADEND,
            ),
            utc_resync: profile.select(
                DASH_TIMINGS_UTC_RESYNC_EMBEDDED,
                DASH_TIMINGS_UTC_RESYNC_DEVICE,
                DASH_TIMINGS_UTC_RESYNC_SERVER,
                DASH_TIMINGS_UTC_RESYNC_HEADEND,
            ),
            host_clock_uncertainty: profile.select(
                DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_EMBEDDED,
                DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_DEVICE,
                DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_SERVER,
                DASH_TIMINGS_HOST_CLOCK_UNCERTAINTY_HEADEND,
            ),
            availability_margin: profile.select(
                DASH_TIMINGS_AVAILABILITY_MARGIN_EMBEDDED,
                DASH_TIMINGS_AVAILABILITY_MARGIN_DEVICE,
                DASH_TIMINGS_AVAILABILITY_MARGIN_SERVER,
                DASH_TIMINGS_AVAILABILITY_MARGIN_HEADEND,
            ),
            early_retry: profile.select(
                DASH_TIMINGS_EARLY_RETRY_EMBEDDED,
                DASH_TIMINGS_EARLY_RETRY_DEVICE,
                DASH_TIMINGS_EARLY_RETRY_SERVER,
                DASH_TIMINGS_EARLY_RETRY_HEADEND,
            ),
            early_retry_cap: profile.select(
                DASH_TIMINGS_EARLY_RETRY_CAP_EMBEDDED,
                DASH_TIMINGS_EARLY_RETRY_CAP_DEVICE,
                DASH_TIMINGS_EARLY_RETRY_CAP_SERVER,
                DASH_TIMINGS_EARLY_RETRY_CAP_HEADEND,
            ),
            early_grace: profile.select(
                DASH_TIMINGS_EARLY_GRACE_EMBEDDED,
                DASH_TIMINGS_EARLY_GRACE_DEVICE,
                DASH_TIMINGS_EARLY_GRACE_SERVER,
                DASH_TIMINGS_EARLY_GRACE_HEADEND,
            ),
            min_mpd_refresh: profile.select(
                DASH_TIMINGS_MIN_MPD_REFRESH_EMBEDDED,
                DASH_TIMINGS_MIN_MPD_REFRESH_DEVICE,
                DASH_TIMINGS_MIN_MPD_REFRESH_SERVER,
                DASH_TIMINGS_MIN_MPD_REFRESH_HEADEND,
            ),
            missing_tail_max: profile.select(
                DASH_TIMINGS_MISSING_TAIL_MAX_EMBEDDED,
                DASH_TIMINGS_MISSING_TAIL_MAX_DEVICE,
                DASH_TIMINGS_MISSING_TAIL_MAX_SERVER,
                DASH_TIMINGS_MISSING_TAIL_MAX_HEADEND,
            ),
            forced_resync_min_gap: profile.select(
                DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_EMBEDDED,
                DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_DEVICE,
                DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_SERVER,
                DASH_TIMINGS_FORCED_RESYNC_MIN_GAP_HEADEND,
            ),
            http_ntp_resolution: profile.select(
                DASH_TIMINGS_HTTP_NTP_RESOLUTION_EMBEDDED,
                DASH_TIMINGS_HTTP_NTP_RESOLUTION_DEVICE,
                DASH_TIMINGS_HTTP_NTP_RESOLUTION_SERVER,
                DASH_TIMINGS_HTTP_NTP_RESOLUTION_HEADEND,
            ),
        }
    }

    /// Replace [`Self::utc_timeout`].
    #[must_use]
    pub fn with_utc_timeout(mut self, utc_timeout: Duration) -> Self {
        self.utc_timeout = utc_timeout;
        self
    }

    /// Replace [`Self::utc_wait`].
    #[must_use]
    pub fn with_utc_wait(mut self, utc_wait: Duration) -> Self {
        self.utc_wait = utc_wait;
        self
    }

    /// Replace [`Self::utc_max_rtt`].
    #[must_use]
    pub fn with_utc_max_rtt(mut self, utc_max_rtt: Duration) -> Self {
        self.utc_max_rtt = utc_max_rtt;
        self
    }

    /// Replace [`Self::utc_resync`].
    #[must_use]
    pub fn with_utc_resync(mut self, utc_resync: Option<Duration>) -> Self {
        self.utc_resync = utc_resync;
        self
    }

    /// Replace [`Self::host_clock_uncertainty`].
    #[must_use]
    pub fn with_host_clock_uncertainty(mut self, host_clock_uncertainty: Duration) -> Self {
        self.host_clock_uncertainty = host_clock_uncertainty;
        self
    }

    /// Replace [`Self::availability_margin`].
    #[must_use]
    pub fn with_availability_margin(mut self, availability_margin: Duration) -> Self {
        self.availability_margin = availability_margin;
        self
    }

    /// Replace [`Self::early_retry`].
    #[must_use]
    pub fn with_early_retry(mut self, early_retry: Duration) -> Self {
        self.early_retry = early_retry;
        self
    }

    /// Replace [`Self::early_retry_cap`].
    #[must_use]
    pub fn with_early_retry_cap(mut self, early_retry_cap: Duration) -> Self {
        self.early_retry_cap = early_retry_cap;
        self
    }

    /// Replace [`Self::early_grace`].
    #[must_use]
    pub fn with_early_grace(mut self, early_grace: Duration) -> Self {
        self.early_grace = early_grace;
        self
    }

    /// Replace [`Self::min_mpd_refresh`].
    #[must_use]
    pub fn with_min_mpd_refresh(mut self, min_mpd_refresh: Duration) -> Self {
        self.min_mpd_refresh = min_mpd_refresh;
        self
    }

    /// Replace [`Self::missing_tail_max`].
    #[must_use]
    pub fn with_missing_tail_max(mut self, missing_tail_max: Duration) -> Self {
        self.missing_tail_max = missing_tail_max;
        self
    }

    /// Replace [`Self::forced_resync_min_gap`].
    #[must_use]
    pub fn with_forced_resync_min_gap(mut self, forced_resync_min_gap: Duration) -> Self {
        self.forced_resync_min_gap = forced_resync_min_gap;
        self
    }

    /// Replace [`Self::http_ntp_resolution`].
    #[must_use]
    pub fn with_http_ntp_resolution(mut self, http_ntp_resolution: Duration) -> Self {
        self.http_ntp_resolution = http_ntp_resolution;
        self
    }
}

/// The counts a [`DashConfig`] bounds the engine with, all the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DashBounds {
    /// See [`DashConfig::rotate_after_failures`].
    pub rotate_after_failures: u32,
    /// See [`DashConfig::max_remembered_done`].
    pub max_remembered_done: usize,
    /// See [`DashConfig::address`].
    pub address: crate::limits::AddressBounds,
    /// See [`DashConfig::utc_max_body_bytes`].
    pub utc_max_body_bytes: usize,
}

impl DashBounds {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            rotate_after_failures: profile.select(
                DASH_BOUNDS_ROTATE_AFTER_FAILURES_EMBEDDED,
                DASH_BOUNDS_ROTATE_AFTER_FAILURES_DEVICE,
                DASH_BOUNDS_ROTATE_AFTER_FAILURES_SERVER,
                DASH_BOUNDS_ROTATE_AFTER_FAILURES_HEADEND,
            ),
            max_remembered_done: profile.select(
                DASH_BOUNDS_MAX_REMEMBERED_DONE_EMBEDDED,
                DASH_BOUNDS_MAX_REMEMBERED_DONE_DEVICE,
                DASH_BOUNDS_MAX_REMEMBERED_DONE_SERVER,
                DASH_BOUNDS_MAX_REMEMBERED_DONE_HEADEND,
            ),
            utc_max_body_bytes: profile.select(
                DASH_BOUNDS_UTC_MAX_BODY_BYTES_EMBEDDED,
                DASH_BOUNDS_UTC_MAX_BODY_BYTES_DEVICE,
                DASH_BOUNDS_UTC_MAX_BODY_BYTES_SERVER,
                DASH_BOUNDS_UTC_MAX_BODY_BYTES_HEADEND,
            ),
            address: crate::limits::AddressBounds::for_profile(profile),
        }
    }

    /// Replace [`Self::rotate_after_failures`].
    #[must_use]
    pub fn with_rotate_after_failures(mut self, rotate_after_failures: u32) -> Self {
        self.rotate_after_failures = rotate_after_failures;
        self
    }

    /// Replace [`Self::max_remembered_done`].
    #[must_use]
    pub fn with_max_remembered_done(mut self, max_remembered_done: usize) -> Self {
        self.max_remembered_done = max_remembered_done;
        self
    }

    /// Replace [`Self::utc_max_body_bytes`].
    #[must_use]
    pub fn with_utc_max_body_bytes(mut self, utc_max_body_bytes: usize) -> Self {
        self.utc_max_body_bytes = utc_max_body_bytes;
        self
    }
}

impl DashConfig {
    /// A configuration running on the caller's `timings` and `bounds`; the clock ladder is
    /// [`DashClockPolicy::Auto`], the live delay comes from the MPD, URLs may cross origins and
    /// an `https` MPD never downgrades to `http`. Set a public field to change any of those.
    #[must_use]
    pub fn new(timings: DashTimings, bounds: DashBounds) -> Self {
        Self {
            clock_policy: DashClockPolicy::Auto,
            utc_timeout: timings.utc_timeout,
            utc_wait: timings.utc_wait,
            utc_max_rtt: timings.utc_max_rtt,
            utc_resync: timings.utc_resync,
            host_clock_uncertainty: timings.host_clock_uncertainty,
            live_delay: None,
            availability_margin: timings.availability_margin,
            early_retry: timings.early_retry,
            early_retry_cap: timings.early_retry_cap,
            early_grace: timings.early_grace,
            min_mpd_refresh: timings.min_mpd_refresh,
            use_availability_time_offset: false,
            cross_origin_urls: true,
            allow_scheme_downgrade: false,
            missing_tail_max: timings.missing_tail_max,
            rotate_after_failures: bounds.rotate_after_failures,
            max_remembered_done: bounds.max_remembered_done,
            address: bounds.address,
            utc_max_body_bytes: bounds.utc_max_body_bytes,
            http_ntp_resolution: timings.http_ntp_resolution,
            forced_resync_min_gap: timings.forced_resync_min_gap,
        }
    }

    /// Check the configuration.
    ///
    /// # Errors
    /// [`DashConfigError`] naming the first field a client cannot run with.
    pub fn validate(&self) -> Result<(), DashConfigError> {
        let invalid = |field| Err(DashConfigError { field });
        if self.utc_timeout.is_zero() {
            return invalid("utc_timeout");
        }
        if self.utc_wait < self.utc_timeout {
            return invalid("utc_wait");
        }
        if self.utc_max_rtt.is_zero() {
            return invalid("utc_max_rtt");
        }
        if self.utc_resync.is_some_and(|d| d.is_zero()) {
            return invalid("utc_resync");
        }
        if self.early_retry.is_zero() {
            return invalid("early_retry");
        }
        if self.min_mpd_refresh.is_zero() {
            return invalid("min_mpd_refresh");
        }
        if self.rotate_after_failures == 0 {
            return invalid("rotate_after_failures");
        }
        if self.max_remembered_done == 0 {
            return invalid("max_remembered_done");
        }
        if self.address.max_timeline_segments == 0 {
            return invalid("address.max_timeline_segments");
        }
        if self.address.max_base_candidates == 0 {
            return invalid("address.max_base_candidates");
        }
        if self.utc_max_body_bytes == 0 {
            return invalid("utc_max_body_bytes");
        }
        Ok(())
    }
}

/// A rejected [`PullLimits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid PullLimits: {field} must be non-zero")]
pub struct PullLimitsError {
    /// The offending field.
    pub field: &'static str,
}

/// The knobs every segment-pull source shares (DESIGN 6.4, "shared with
/// HLS"): the session owns them in its own config and passes them in; they
/// are deliberately not part of [`DashConfig`].
#[derive(Debug, Clone, PartialEq)]
pub struct PullLimits {
    /// Video Representation selection limits
    /// ([`broadcast_net::abr::Policy`]).
    pub policy: broadcast_net::abr::Policy,
    /// Preferred audio language (BCP 47); the first AdaptationSet whose
    /// `@lang` matches by prefix and whose Role is not
    /// `commentary`/`description` is chosen, else Role `main`, else the first.
    pub preferred_audio_language: Option<String>,
    /// MPD parse bounds; `limits.max_bytes` is the MPD body cap.
    pub limits: broadcast_dash::limits::Limits,
    /// The ISO BMFF reader's hostile-input caps for every init and segment.
    pub isobmff_limits: isobmff::Limits,
    /// Largest accepted init, index or segment body, bytes.
    pub max_segment_bytes: usize,
    /// Segment requests kept outstanding at once, counting bodies that have
    /// arrived but are not yet delivered; must be at least 1 ([`PullLimits::validate`]).
    pub max_inflight_segments: usize,
    /// Consecutive failures of one segment after which a static presentation
    /// ends with a fatal error; `0` makes the first failure final and
    /// `u32::MAX` retries forever (the `broadcast-client` rule).
    pub max_segment_failures: u32,
    /// The same for the init and index resources.
    pub max_init_failures: u32,
}

impl PullLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_segment_bytes: profile.select(
                PULL_MAX_SEGMENT_BYTES_EMBEDDED,
                PULL_MAX_SEGMENT_BYTES_DEVICE,
                PULL_MAX_SEGMENT_BYTES_SERVER,
                PULL_MAX_SEGMENT_BYTES_HEADEND,
            ),
            max_inflight_segments: profile.select(
                PULL_MAX_INFLIGHT_SEGMENTS_EMBEDDED,
                PULL_MAX_INFLIGHT_SEGMENTS_DEVICE,
                PULL_MAX_INFLIGHT_SEGMENTS_SERVER,
                PULL_MAX_INFLIGHT_SEGMENTS_HEADEND,
            ),
            max_segment_failures: profile.select(
                PULL_MAX_SEGMENT_FAILURES_EMBEDDED,
                PULL_MAX_SEGMENT_FAILURES_DEVICE,
                PULL_MAX_SEGMENT_FAILURES_SERVER,
                PULL_MAX_SEGMENT_FAILURES_HEADEND,
            ),
            max_init_failures: profile.select(
                PULL_MAX_INIT_FAILURES_EMBEDDED,
                PULL_MAX_INIT_FAILURES_DEVICE,
                PULL_MAX_INIT_FAILURES_SERVER,
                PULL_MAX_INIT_FAILURES_HEADEND,
            ),
            policy: broadcast_net::abr::Policy::default(),
            preferred_audio_language: None,
            limits: PULL_MPD_LIMITS[profile_index(profile)].clone(),
            isobmff_limits: PULL_ISOBMFF_LIMITS[profile_index(profile)].clone(),
        }
    }

    /// Replace [`Self::max_segment_bytes`].
    #[must_use]
    pub fn with_max_segment_bytes(mut self, max_segment_bytes: usize) -> Self {
        self.max_segment_bytes = max_segment_bytes;
        self
    }

    /// Replace [`Self::max_inflight_segments`].
    #[must_use]
    pub fn with_max_inflight_segments(mut self, max_inflight_segments: usize) -> Self {
        self.max_inflight_segments = max_inflight_segments;
        self
    }

    /// Replace [`Self::max_segment_failures`].
    #[must_use]
    pub fn with_max_segment_failures(mut self, max_segment_failures: u32) -> Self {
        self.max_segment_failures = max_segment_failures;
        self
    }

    /// Replace [`Self::max_init_failures`].
    #[must_use]
    pub fn with_max_init_failures(mut self, max_init_failures: u32) -> Self {
        self.max_init_failures = max_init_failures;
        self
    }

    /// Replace [`Self::policy`].
    #[must_use]
    pub fn with_policy(mut self, policy: broadcast_net::abr::Policy) -> Self {
        self.policy = policy;
        self
    }

    /// Replace [`Self::preferred_audio_language`].
    #[must_use]
    pub fn with_preferred_audio_language(
        mut self,
        preferred_audio_language: Option<String>,
    ) -> Self {
        self.preferred_audio_language = preferred_audio_language;
        self
    }

    /// Replace [`Self::limits`].
    #[must_use]
    pub fn with_limits(mut self, limits: broadcast_dash::limits::Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Replace [`Self::isobmff_limits`].
    #[must_use]
    pub fn with_isobmff_limits(mut self, isobmff_limits: isobmff::Limits) -> Self {
        self.isobmff_limits = isobmff_limits;
        self
    }

    /// Reject limits that cannot work.
    ///
    /// # Errors
    /// [`PullLimitsError`] naming the first zero size bound or zero window.
    pub fn validate(&self) -> Result<(), PullLimitsError> {
        if self.limits.max_bytes == 0 {
            return Err(PullLimitsError {
                field: "limits.max_bytes",
            });
        }
        if self.max_segment_bytes == 0 {
            return Err(PullLimitsError {
                field: "max_segment_bytes",
            });
        }
        if self.max_inflight_segments == 0 {
            return Err(PullLimitsError {
                field: "max_inflight_segments",
            });
        }
        Ok(())
    }

    pub(crate) fn window(&self) -> usize {
        self.max_inflight_segments
    }
}

#[cfg(test)]
mod dash_client_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let timings = DashTimings::for_profile(Profile::Server);
        assert_eq!(timings.utc_timeout, Duration::from_secs(2));
        assert_eq!(timings.utc_resync, Some(Duration::from_secs(600)));
        assert_eq!(timings.early_retry, Duration::from_millis(250));
        let bounds = DashBounds::for_profile(Profile::Server);
        assert_eq!(bounds.max_remembered_done, 4096);
        assert_eq!(bounds.address.max_base_candidates, 64);
        assert_eq!(bounds.utc_max_body_bytes, 4096);
        let pull = PullLimits::for_profile(Profile::Server);
        assert_eq!(pull.max_segment_bytes, 64 << 20);
        assert_eq!(pull.max_inflight_segments, 4);
        assert_eq!(pull.max_segment_failures, 8);
        let headend = PullLimits::for_profile(Profile::Headend);
        assert_eq!(headend.max_segment_bytes, 256 << 20);
        assert_eq!(headend.max_inflight_segments, 16);
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let b = DashBounds::for_profile(p);
            let l = PullLimits::for_profile(p);
            [
                u64::try_from(b.max_remembered_done).unwrap_or(u64::MAX),
                b.address.max_timeline_segments,
                u64::try_from(b.address.max_base_candidates).unwrap_or(u64::MAX),
                u64::try_from(b.utc_max_body_bytes).unwrap_or(u64::MAX),
                u64::try_from(l.max_segment_bytes).unwrap_or(u64::MAX),
                u64::try_from(l.max_inflight_segments).unwrap_or(u64::MAX),
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
