//! MPEG-DASH pull ingest source (issue #758): a remote MPD and its segments pulled by a
//! relay-mode [`broadcast_client::Session`] through the shared session host
//! (`crate::source::client_host`).
//!
//! The session owns DASH: it parses the MPD, resolves addressing for every Period and selected
//! AdaptationSet, runs the UTC clock ladder (`UTCTiming`, the host clock, the response `Date`),
//! refreshes live MPDs (conditionally), joins near the live edge, gates each request on the
//! segment's availability, retries and classifies failures and selects the tracks. The host
//! performs its HTTP requests and anchors the session's wall clock to the host clock (re-read
//! every `DashConfig::utc_resync`); the sample timeline is stitched across Period boundaries
//! (`EventIngest::stitching`) because a `Trunk` feeds segmenters that expect time to move
//! forward.
//!
//! Per Period the session plays one video AdaptationSet (the highest-bandwidth Representation
//! its policy allows) and one audio AdaptationSet, on a single timeline.
//!
//! # Cross-origin URLs
//!
//! A server-side pull must not fetch whatever address a remote manifest names
//! (`http://169.254.169.254/...` as a `BaseURL`). By default every URL derived from the MPD
//! (`BaseURL`, segments, `UTCTiming`) must have the origin of the MPD itself, after redirects; a
//! Representation that leaves it is dropped. A route opts out with
//! [`DashPullRoute::with_cross_origin_urls`] (`allow_cross_origin` in the config file), for the
//! usual case of an MPD served from an origin and segments from a CDN.

use std::sync::Arc;

use broadcast_client::{Config, SourceKind};
use media_plane::ingress::HandshakePolicy;
use media_plane::trunk::TrunkConfig;

use crate::error::Result;
use crate::source::client_host::EventIngest;
use crate::source::pull_target::{PullKind, PullRoute, SegmentedPull, run_segmented};
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

/// How many ways the in-flight budget is shared: the segments' share is one of these.
const SEGMENT_WINDOW_SHARE: usize = 2;

/// Segment requests kept outstanding by the session, half of
/// [`crate::source::PullLimits::max_inflight_fetches`], which leaves room for the MPD, the inits
/// and the `UTCTiming` requests.
fn segment_window(limits: &crate::source::PullLimits) -> usize {
    (limits.max_inflight_fetches / SEGMENT_WINDOW_SHARE).max(1)
}
const WHAT: &str = "dash-pull";

/// A remote MPEG-DASH presentation to pull: its MPD URL, which may carry
/// `user:pass@` userinfo (see [`Debug`]'s redaction and
/// `crate::config::InputSpec::validate`).
pub type DashPullRoute = PullRoute<DashPullKind>;

/// The [`PullKind`] of a [`DashPullRoute`].
#[derive(Debug, Clone, Copy)]
pub struct DashPullKind;

impl PullKind for DashPullKind {
    const ROUTE: &'static str = "DashPullRoute";
    type Extra = bool;

    fn debug_extra(extra: &bool) -> Vec<(&'static str, &dyn std::fmt::Debug)> {
        vec![("allow_cross_origin", extra)]
    }
}

impl SegmentedPull for DashPullKind {
    const WHAT: &'static str = WHAT;

    fn session_config(route: &DashPullRoute) -> Config {
        session_config(route)
    }

    fn ingest() -> EventIngest {
        EventIngest::new().stitching()
    }

    fn clock_resync(config: &Config) -> Option<std::time::Duration> {
        config.dash.utc_resync
    }
}

impl DashPullRoute {
    /// Lets the MPD name `BaseURL`, segment and `UTCTiming` URLs on another
    /// origin than its own. Off by default; see the module documentation.
    #[must_use]
    pub fn with_cross_origin_urls(mut self, allow: bool) -> Self {
        self.extra = allow;
        self
    }

    pub(crate) fn allow_cross_origin(&self) -> bool {
        self.extra
    }
}

/// Parse an `MPD@availabilityStartTime`-style `xs:dateTime` into Unix seconds
/// through `dash-runtime`'s reader (§5.3.1.2). `None` for any shape its
/// accepted subset rejects. A lexical `Z` guard keeps offset forms and a
/// missing zone out: the reader would convert an offset, this field is UTC.
#[cfg(all(test, feature = "whip", feature = "whep"))]
fn parse_iso8601_utc(s: &str) -> Option<u64> {
    if !s.trim().ends_with('Z') {
        return None;
    }
    let parsed = broadcast_dash::xs_datetime::parse_xs_datetime(s).ok()?;
    u64::try_from(parsed.unix.as_second()).ok()
}

/// test seam over [`parse_iso8601_utc`].
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn parse_iso8601_utc_for_test(s: &str) -> Option<u64> {
    parse_iso8601_utc(s)
}

pub(crate) fn session_config(route: &DashPullRoute) -> Config {
    let mut config = route.target.segmented_config(SourceKind::Dash);
    config.dash.cross_origin_urls = route.allow_cross_origin();
    config.utc_timing_credentials = false;
    config.max_inflight_segments = segment_window(&route.target.limits);
    config
}

/// Drives `route` until a static MPD has played to its end or the session fails outright; a
/// dynamic MPD never ends on its own.
///
/// `route_handle` is the driver-backed registry side of issue #805 task 2 — see
/// `crate::source::rtsp::run_rtsp`'s own doc for what `crate::source::report_driver_progress`
/// does with it each iteration.
pub async fn run_dash_pull(
    route: &DashPullRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<crate::route::RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    run_segmented(
        route,
        trunk_config,
        handshake,
        route_handle,
        cancel,
        Arc::new(crate::clock::SystemHostClock::new()),
    )
    .await
}
