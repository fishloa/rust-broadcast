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
