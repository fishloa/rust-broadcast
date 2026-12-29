//! The target every pull route shares: a name for logging/metrics, the source
//! URL (which may carry `user:pass@` userinfo), the ingest timeouts, the
//! config-supplied credentials (which take precedence over URL userinfo) and
//! the config-supplied PES unit ceiling.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use broadcast_auth::Credentials;
use media_plane::ingress::HandshakePolicy;
use media_plane::trunk::TrunkConfig;
use tokio_util::sync::CancellationToken;

use crate::route::RouteHandle;
use crate::source::client_host::{EventIngest, SessionLabels, SessionStep};
use broadcast_net::backoff::BackoffSteps;
use broadcast_net::timeouts::Timeouts;

#[derive(Clone)]
pub(crate) struct PullTarget {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) timeouts: Timeouts,
    pub(crate) auth: Option<Credentials>,
    pub(crate) max_pes_unit_bytes: Option<NonZeroUsize>,
    pub(crate) damaged_units: transmux::UnitLossPolicy,
    /// What each damage report from this route's input means (set from the
    /// route's config; the default reports everything and fails on nothing).
    pub(crate) damage_policy: broadcast_core::damage::DamagePolicy,
    /// The route's supervisor reconnect pacing: the first wait, its cap and
    /// the factor it grows by (the route configuration's values).
    pub(crate) reconnect: crate::source::ReconnectPacing,
    /// The memory-bearing bounds of this input.
    pub(crate) limits: crate::source::PullLimits,
}

/// Waits before the retries of a failed manifest, playlist or segment. The first is short because
/// most failures are a segment that is announced a moment before it can be fetched.
const RETRY_STEPS: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// Wait between retries once the steps are used: how late a pull notices that its origin is back.
const RETRY_CAP: Duration = Duration::from_secs(10);
/// Failures of one segment, init or key before it is given up: about a minute of retries.
const MAX_FAILURES: u32 = 11;

impl PullTarget {
    pub(crate) fn new(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            timeouts: crate::source::default_timeouts(),
            auth: None,
            max_pes_unit_bytes: None,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            reconnect: crate::source::ReconnectPacing::default(),
            limits: crate::source::PullLimits::default(),
        }
    }

    pub(crate) fn with_reconnect(mut self, reconnect: crate::source::ReconnectPacing) -> Self {
        self.reconnect = reconnect;
        self
    }

    /// The session settings every segmented pull (HLS, DASH, Smooth) shares; each protocol adds
    /// its own.
    pub(crate) fn segmented_config(
        &self,
        kind: broadcast_client::SourceKind,
    ) -> broadcast_client::Config {
        let mut config = broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .into_relay();
        config.damage_policy = self.damage_policy.clone();
        config.kind = kind;
        let mut config = config.with_timeouts(self.timeouts);
        config.max_queued_bytes = self.limits.segmented_event_queue_bytes();
        config.max_manifest_bytes = self.limits.max_http_body_bytes;
        config.max_segment_bytes = self.limits.max_http_body_bytes;
        config.backoff = BackoffSteps {
            steps: RETRY_STEPS.to_vec(),
            cap: RETRY_CAP,
        };
        config.max_segment_failures = MAX_FAILURES;
        config.max_key_failures = MAX_FAILURES;
        self.reconnect.apply_healthy(&mut config);
        config
    }

    pub(crate) fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub(crate) fn with_limits(mut self, limits: crate::source::PullLimits) -> Self {
        self.limits = limits;
        self
    }

    pub(crate) fn with_auth(mut self, auth: Option<Credentials>) -> Self {
        self.auth = auth;
        self
    }

    pub(crate) fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    pub(crate) fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }

    pub(crate) fn with_max_pes_unit_bytes(mut self, max: Option<NonZeroUsize>) -> Self {
        self.max_pes_unit_bytes = max;
        self
    }

    /// `Debug` body of a route: `url` may carry a live origin's `user:pass@`
    /// userinfo and `auth` a raw password/token, so neither renders verbatim.
    pub(crate) fn debug(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        route: &str,
        extra: &[(&str, &dyn std::fmt::Debug)],
    ) -> std::fmt::Result {
        let mut d = f.debug_struct(route);
        d.field("name", &self.name)
            .field("url", &crate::redact::redact_url(&self.url))
            .field("auth", &self.auth.as_ref().map(|_| "***"));
        for (name, value) in extra {
            d.field(name, value);
        }
        d.finish()
    }
}

/// Names a kind of pull route and carries its route-specific option.
pub trait PullKind {
    /// The route's name in `Debug` output.
    const ROUTE: &'static str;
    /// A route-specific option set by a builder method on the concrete route.
    type Extra: Clone + Default;
    /// `Debug` fields contributed by [`PullKind::Extra`].
    fn debug_extra(_extra: &Self::Extra) -> Vec<(&'static str, &dyn std::fmt::Debug)> {
        Vec::new()
    }
}

/// A pull route: a name, source URL, timeouts and credentials for one [`PullKind`]. [`RtspRoute`],
/// [`TsHttpRoute`], [`HlsPullRoute`], [`SmoothPullRoute`] and
/// [`DashPullRoute`] are this type under their kind.
///
/// [`RtspRoute`]: crate::source::rtsp::RtspRoute
/// [`TsHttpRoute`]: crate::source::ts_http::TsHttpRoute
/// [`HlsPullRoute`]: crate::source::hls_pull::HlsPullRoute
/// [`SmoothPullRoute`]: crate::source::smooth_pull::SmoothPullRoute
/// [`DashPullRoute`]: crate::source::dash_pull::DashPullRoute
pub struct PullRoute<K: PullKind> {
    pub(crate) target: PullTarget,
    pub(crate) extra: K::Extra,
}

impl<K: PullKind> Clone for PullRoute<K> {
    fn clone(&self) -> Self {
        Self {
            target: self.target.clone(),
            extra: self.extra.clone(),
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): `url` may carry a live
/// origin's `user:pass@` userinfo, so it must never render verbatim; `auth`
/// (if present) carries a raw password/token, also never rendered verbatim.
impl<K: PullKind> std::fmt::Debug for PullRoute<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.target.debug(f, K::ROUTE, &K::debug_extra(&self.extra))
    }
}

impl<K: PullKind> PullRoute<K> {
    /// Build a route descriptor for the source at `url`.
    pub fn new(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            target: PullTarget::new(name, url),
            extra: K::Extra::default(),
        }
    }

    /// Overrides the default [`Timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.target = self.target.with_timeouts(timeouts);
        self
    }

    /// Attaches config-supplied credentials, overriding any URL userinfo.
    #[must_use]
    pub fn with_auth(mut self, auth: Option<Credentials>) -> Self {
        self.target = self.target.with_auth(auth);
        self
    }

    /// Sets the memory-bearing bounds of this input, from the configuration.
    #[must_use]
    pub fn with_limits(mut self, limits: crate::source::PullLimits) -> Self {
        self.target = self.target.with_limits(limits);
        self
    }

    /// Sets what the TS demuxer does with a damaged access unit.
    #[must_use]
    pub fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.target = self.target.with_damaged_units(damaged_units);
        self
    }

    /// Sets the config-supplied PES unit ceiling; `None` is unlimited.
    #[must_use]
    pub fn with_max_pes_unit_bytes(mut self, max: Option<NonZeroUsize>) -> Self {
        self.target = self.target.with_max_pes_unit_bytes(max);
        self
    }

    /// Sets this route's supervisor reconnect pacing, from the route's
    /// configuration.
    #[must_use]
    pub fn with_reconnect(mut self, reconnect: crate::source::ReconnectPacing) -> Self {
        self.target = self.target.with_reconnect(reconnect);
        self
    }

    /// Sets what each damage report from this route's input means, from the
    /// route's configuration. A `Fail` policy ends this input's run; the
    /// supervisor then restarts it as it does after any input failure.
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.target = self.target.with_damage_policy(damage_policy);
        self
    }
}

impl<K: PullKind> crate::source::Source for PullRoute<K> {
    fn stream_name(&self) -> &str {
        &self.target.name
    }
}

/// How the supervisor drives one [`PullKind`]: the `Trunk` shape its ingest
/// needs and the one async drive loop. [`spawn_pull`](crate::origin) is
/// generic over this, so the five pull routes share a single spawn path.
pub(crate) trait PullDrive: PullKind + Sized + 'static {
    /// `true` for a segment-pulling kind, whose `Trunk` needs a timed ring
    /// deep enough for one fetched segment.
    const SEGMENTED: bool;

    /// Runs one ingest attempt; resolves only when the attempt ends.
    fn drive(
        route: Arc<PullRoute<Self>>,
        trunk_config: TrunkConfig,
        handshake: HandshakePolicy,
        route_handle: Arc<RouteHandle>,
        cancel: CancellationToken,
    ) -> impl Future<Output = crate::Result<()>> + Send;
}

/// A pull kind that pulls segments (HLS, DASH, Smooth): what it adds to the one way they are run.
pub(crate) trait SegmentedPull: PullKind<Extra: Send + Sync> + Sized + 'static {
    const WHAT: &'static str;

    fn session_config(route: &PullRoute<Self>) -> broadcast_client::Config;

    fn ingest() -> EventIngest {
        EventIngest::new()
    }

    /// How often the host re-anchors the session's wall clock, for a kind that has one.
    fn clock_resync(_config: &broadcast_client::Config) -> Option<std::time::Duration> {
        None
    }
}

/// Runs a segmented pull to its end, its session's instants taken from `clock`; the route is
/// marked ended when the session ends on its own.
pub(crate) async fn run_segmented<K: SegmentedPull>(
    route: &PullRoute<K>,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
    cancel: CancellationToken,
    clock: Arc<dyn crate::clock::HostClock>,
) -> crate::Result<()> {
    let target = &route.target;
    let config = K::session_config(route);
    let resync = K::clock_resync(&config);
    let step = SessionStep::open(
        &target.url,
        config,
        target.auth.clone(),
        SessionLabels::new(K::WHAT, target.timeouts).session_retries(),
        Arc::clone(route_handle),
        false,
    )?
    .with_clock(clock)
    .with_clock_resync(resync);
    let result = step
        .run(
            K::ingest(),
            trunk_config,
            handshake,
            cancel,
            target.timeouts,
        )
        .await;
    crate::source::finish_vod(route_handle, result)
}

impl<K: SegmentedPull> PullDrive for K {
    const SEGMENTED: bool = true;

    async fn drive(
        route: Arc<PullRoute<Self>>,
        trunk_config: TrunkConfig,
        handshake: HandshakePolicy,
        route_handle: Arc<RouteHandle>,
        cancel: CancellationToken,
    ) -> crate::Result<()> {
        run_segmented(
            &route,
            trunk_config,
            handshake,
            &route_handle,
            cancel,
            Arc::new(crate::clock::SystemHostClock::new()),
        )
        .await
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    /// The waits before a segment is given up, without jitter.
    fn hold(config: &broadcast_client::Config) -> Duration {
        let retries = config.max_segment_failures as usize - 1;
        (0..retries)
            .map(|i| {
                config
                    .backoff
                    .steps
                    .get(i)
                    .copied()
                    .unwrap_or(config.backoff.cap)
            })
            .sum()
    }

    #[test]
    fn every_segmented_pull_retries_soon_and_keeps_its_limits() {
        let limits = crate::source::PullLimits::default()
            .with_max_http_body_bytes(1 << 20)
            .with_max_inflight_fetches(6);
        let mut hls = crate::source::hls_pull::HlsPullRoute::new("q", "http://127.0.0.1:1/a.m3u8");
        let mut dash =
            crate::source::dash_pull::DashPullRoute::new("q", "http://127.0.0.1:1/a.mpd");
        let mut smooth =
            crate::source::smooth_pull::SmoothPullRoute::new("q", "http://127.0.0.1:1/Manifest");
        hls.target.limits = limits;
        dash.target.limits = limits;
        smooth.target.limits = limits;
        let hls = crate::source::hls_pull::session_config(&hls);
        let dash = crate::source::dash_pull::session_config(&dash);
        let smooth = crate::source::smooth_pull::session_config(&smooth);
        for config in [&hls, &dash, &smooth] {
            assert_eq!(config.backoff.steps[0], Duration::from_millis(500));
            assert_eq!(config.backoff.cap, Duration::from_secs(10));
            assert_eq!(config.max_manifest_bytes, 1 << 20);
            assert_eq!(config.max_segment_bytes, 1 << 20);
        }
        assert_eq!(hold(&dash), Duration::from_millis(15_500));
        assert_eq!(hold(&hls), Duration::from_millis(65_500));
        assert_eq!(hold(&smooth), hold(&hls));
        assert_eq!(hls.max_inflight_segments, 6);
        assert_eq!(
            (dash.max_inflight_segments, smooth.max_inflight_segments),
            (3, 3)
        );
    }
}
