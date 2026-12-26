//! Per-route ingest supervisor: drive a route's ingest attempt (dial/listen,
//! establish, ingest) and — on a connect/handshake failure, an ingest error,
//! or the source cleanly ending before ever reconnecting — retry with capped
//! exponential backoff, until shutdown fires.
//!
//! **Except** two failure kinds that will never succeed on retry (issue
//! #957, found against a real Axis camera): a wrong password (surfacing as
//! [`MultimuxError::Auth`], allowed a small bounded number of attempts first
//! — see `MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT` — to tolerate a camera still
//! finishing its boot) and a `404 Not Found` specifically on RTSP DESCRIBE
//! (a wrong URL path). Either stops the loop outright, sets
//! [`RouteHandle::health`] to [`HealthState::Failed`] (surfaced by the admin
//! API's route status) rather than the ordinary
//! [`HealthState::Reconnecting`], and this task simply ends — an operator
//! sees "failed", not an endless warn-level reconnect loop for a password
//! that will never start working. Every other failure keeps retrying
//! forever as before.
//!
//! Before this module, `origin::serve` spawned a one-shot per-route task:
//! connect once, ingest once, and on any failure just `eprintln!` and let the
//! task die for good — after which the HTTP origin kept serving the frozen
//! last playlist as `200 OK` forever. [`supervise_driver`] replaces that
//! one-shot task with a loop, and keeps [`RouteHandle::health`] in sync so a
//! client/output can (eventually) see that a route stopped producing new
//! media rather than silently going stale.
//!
//! [`supervise_driver`] is `#[tracing::instrument]`ed with the route name as a
//! `tracing` span field, so every event it emits (attempt success/failure,
//! reconnect, backoff) is attributed to its route without repeating the name
//! in every message. Never logs the source URL/credentials — every
//! `crate::source::*::run_*` entry point it wraps already keeps those out of
//! its own error/log messages.
//!
//! # History: the deleted `supervise`/`SourceConnector` pair
//!
//! Every input kind once drove a hand-rolled `connect()` + pull loop behind an
//! associated-type `SourceConnector` trait, reconnected by a `supervise`
//! function that this module also defined. Issue #805 ported all nine input
//! kinds (rtsp/rtp/ts_udp/ts_http/srt/hls_pull/dash_pull/smooth_pull/rtmp) onto
//! `media_plane::ingress`'s `Dialer`/`Listener` + `IngestSession` traits
//! instead — task 5 deleted `SourceConnector`/`supervise`/`crate::pipeline`
//! outright once RTMP (task 4, the last holdout) left them with no remaining
//! caller. [`supervise_driver`] is the one surviving supervisor loop; a
//! [`crate::registry::SchemeRegistry`]-registered `Custom` input factory
//! drives its own `media_plane::ingress::Dialer`/`IngestSession` through it
//! exactly the same way every built-in `run_*` entry point does — see
//! `examples/custom_scheme.rs`.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use broadcast_core::stage;
use broadcast_net::backoff::{ConnectionState, InvalidBackoff, RetrySchedule, mix_seed};

use crate::MultimuxError;
use crate::error::{Phase, ProtocolFailure};
use crate::route::{HealthState, RouteHandle};

use crate::source::{
    DEFAULT_RECONNECT_FIRST_WAIT as DEFAULT_BACKOFF_MIN,
    DEFAULT_RECONNECT_GROWTH as DEFAULT_BACKOFF_FACTOR,
    DEFAULT_RECONNECT_MAX_WAIT as DEFAULT_BACKOFF_MAX,
};

/// The jitter seed a fresh [`Backoff`] draws from: this process's own OS
/// entropy, so two routes opened together do not reconnect in lockstep.
fn fresh_seed() -> u64 {
    mix_seed(crate::source::seed_entropy())
}

/// How many *consecutive* auth-rejected attempts [`supervise_driver`]
/// tolerates before declaring the failure permanent (issue #957).
///
/// A wrong password will never succeed on retry, so in the steady state a
/// single `401`/`403` is enough to know retrying is pointless. But issue
/// #957's own hardware finding is that a camera still finishing its boot can
/// transiently answer `401` before its auth subsystem is up — observed on
/// the same Axis units this fix was verified against — so declaring
/// permanence on the very first rejection would misfire during a normal
/// power-cycle/reboot, not just a typo'd password.
///
/// 5 is chosen against [`Backoff::production_default`]'s schedule (500 ms,
/// 1 s, 2 s, 4 s, 8 s — about 15.5 s cumulative before the 5th attempt):
/// comfortably longer than the few-second auth-subsystem warm-up this
/// issue's own DESCRIBE-Unauthorized-then-recovers observation showed, while
/// still failing fast in human terms for a genuinely wrong password (an
/// operator does not want to wait minutes to be told their credentials are
/// bad). A caller using a much slower custom [`Backoff`] gets a
/// proportionally longer permanence window, which is the right direction to
/// err — a device given more time to prove a rejection isn't transient
/// should get more time, not less.
const MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT: u32 = 5;

/// Consecutive `404 Not Found`-on-DESCRIBE attempts tolerated before the
/// route is declared permanently failed (issue #1083, C3).
///
/// A wrong URL path never self-heals, but many relays/cameras answer `404`
/// on an RTSP path until their upstream publisher is up, then start
/// answering `200` — declaring the route dead after a single `404` gave up on
/// a source that would have worked seconds later. Bounded exactly like the
/// auth path, so a genuinely wrong path still fails in human terms.
const MAX_DESCRIBE_NOT_FOUND_BEFORE_PERMANENT: u32 = 5;

/// Classifies an `attempt` failure as "certain to fail again" vs. "worth
/// supervised retry" (issue #957). Every other failure (network, transport,
/// server-side 5xx, protocol errors) is genuinely transient — the camera
/// rebooted, the network blipped, the far end restarted — so only three kinds
/// are ever permanent (the third, [`is_invalid_config`], is declared on the first attempt):
///
/// - [`MultimuxError::Auth`] — a `401`/`403` that persisted after
///   credentials were supplied (`crate::source::rtsp::response_error`'s
///   classification). Bounded by `MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT` by
///   the caller, not here — a single auth rejection alone is not yet
///   permanent (see that constant's doc).
/// - A `404 Not Found` specifically on **DESCRIBE** — a wrong URL path,
///   which (unlike a transient reboot) never self-heals on retry either.
///   `MultimuxError::Protocol` carries no numeric status code (this crate's
///   error type is out of scope for this fix — see issue #957's discussion),
///   so this matches the exact `reason` text
///   `crate::source::rtsp::response_error` formats for a non-2xx response
///   (`format!("non-success status {status}")` with `StatusCode::NotFound`'s
///   `Display` rendering `"Not Found"`); any other phase or reason text
///   falls through to the transient/retry path, matching every non-RTSP
///   input kind's own `Protocol`-shaped errors (SRT/RTMP/HTTP-pull, none of
///   which reuse this exact phase/reason pairing).
pub(crate) fn is_auth_failure(err: &MultimuxError) -> bool {
    matches!(err, MultimuxError::Auth(_))
}

/// See [`is_auth_failure`]'s doc — the DESCRIBE-404 half of the same
/// classification.
pub(crate) fn is_permanent_describe_not_found(err: &MultimuxError) -> bool {
    matches!(
        err,
        MultimuxError::Protocol { phase, kind }
            if *phase == Phase::Describe
                && matches!(kind, ProtocolFailure::Status(s) if *s == http::StatusCode::NOT_FOUND)
    )
}

/// A route configuration the source refused (a field the session or the route cannot run with):
/// retrying cannot succeed, so the route is declared permanently failed on the first attempt.
pub(crate) fn is_invalid_config(err: &MultimuxError) -> bool {
    matches!(err, MultimuxError::ConfigInvalid { .. })
}

/// The supervisor's reconnect pacing: `broadcast_common`'s one capped,
/// jittered [`RetrySchedule`] (issue #2471 — the workspace keeps this rule in
/// one place) driven through the workspace's one connection state
/// ([`ConnectionState`], issue #4243), which owns the attempt counter and the
/// healthy-reset rule.
///
/// [`Backoff::next_delay`] reports the wait for *this* attempt, then grows the
/// series (capped at `max`) for the next; [`Backoff::reset`] returns it to the
/// floor (and marks the connection healthy) so a long outage does not
/// permanently slow down subsequent quick recoveries.
///
/// The jitter is deliberately part of the delay (a fleet of inputs pointed at
/// one server must not reconnect in lockstep): the first delay is exactly
/// `min`, and every later one is within a sixth below its step.
#[derive(Debug, Clone)]
pub struct Backoff {
    connection: ConnectionState,
    min: Duration,
    max: Duration,
    factor: f64,
    connected_at: Option<Instant>,
    /// The instant the shared state's microsecond clock is measured from.
    epoch: Instant,
}

impl Backoff {
    /// A backoff starting at `min`, growing by `factor` on every
    /// [`next_delay`](Backoff::next_delay), never exceeding `max`, whose series
    /// restarts after a connection that stayed up for `healthy` (the caller's
    /// value: this crate's route configuration supplies it).
    ///
    /// # Errors
    ///
    /// [`InvalidBackoff`] exactly as [`RetrySchedule::new`] rejects the bounds.
    pub fn new(
        min: Duration,
        max: Duration,
        factor: f64,
        healthy: Duration,
    ) -> Result<Self, InvalidBackoff> {
        Self::with_seed(min, max, factor, healthy, fresh_seed())
    }

    /// Exact form of [`Self::new`], for a caller that supplies the jitter seed.
    ///
    /// # Errors
    ///
    /// [`InvalidBackoff`] exactly as [`RetrySchedule::new`] rejects the bounds.
    pub fn with_seed(
        min: Duration,
        max: Duration,
        factor: f64,
        healthy: Duration,
        seed: u64,
    ) -> Result<Self, InvalidBackoff> {
        let schedule = RetrySchedule::new(min, max, factor, seed)?;
        Ok(Self {
            connection: ConnectionState::new(schedule, healthy),
            min,
            max,
            factor,
            connected_at: None,
            epoch: Instant::now(),
        })
    }

    /// Reasonable production defaults: 500 ms min, 30 s max, factor 2.0, and a
    /// series that restarts after `healthy` (the route configuration's own
    /// value, [`crate::config::DEFAULT_HEALTHY_CONNECTION`] by default).
    ///
    /// # Errors
    ///
    /// Never in practice: the defaults are a nonzero floor under a larger cap
    /// with a factor of two, which [`RetrySchedule::new`] accepts; the `Result`
    /// is [`Self::with_seed`]'s.
    pub fn production_default(healthy: Duration) -> Result<Self, InvalidBackoff> {
        Self::with_seed(
            DEFAULT_BACKOFF_MIN,
            DEFAULT_BACKOFF_MAX,
            DEFAULT_BACKOFF_FACTOR,
            healthy,
            fresh_seed(),
        )
    }

    /// The healthy span this backoff was built with.
    pub fn healthy(&self) -> Duration {
        self.connection.healthy()
    }

    /// The connection this backoff paces came up at `now`, as of the previous
    /// [`next_delay`](Self::next_delay) or [`reset`](Self::reset).
    pub fn mark_connected(&mut self, now: Instant) {
        self.connected_at = Some(now);
    }

    /// The span from `base` to `at` in whole microseconds, saturating instead
    /// of wrapping (a clock that went backwards reads as no time passed).
    fn micros_since(base: Instant, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(base).as_micros()).unwrap_or(u64::MAX)
    }

    /// Returns the delay to wait for *this* attempt, then grows the
    /// internal delay (capped at `max`) for the next call. A connection that
    /// had stayed up for the healthy span since [`mark_connected`](Self::mark_connected)
    /// first restarts the series.
    pub fn next_delay(&mut self) -> Duration {
        let now = self.connected_at.unwrap_or_else(Instant::now);
        let retry = self.connection.disconnected(self.stamp(now));
        retry.delay
    }

    /// How many consecutive failures the current series has counted.
    pub fn attempts(&self) -> u32 {
        self.connection.attempts()
    }

    /// The state's own microsecond clock position for `at`: measured from the
    /// instant this backoff was built, which every `Instant` it is given is
    /// ordered against.
    fn stamp(&self, at: Instant) -> stage::Instant {
        stage::Instant::from_micros(Self::micros_since(self.epoch, at))
    }

    /// The delay for attempt number `attempt` (0-based) without touching the
    /// running state. The stateless form of repeated [`Self::next_delay`] calls,
    /// which shares the one capped-exponential [`RetrySchedule`] rather than a
    /// shift-based copy beside it (audit r07-O1).
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        self.connection.schedule().raw_delay_for_attempt(attempt)
    }

    /// Resets the delay back to `min` — call after a successful connect so
    /// the *next* outage starts backing off from the bottom again.
    pub fn reset(&mut self) {
        let seed = fresh_seed();
        if let Ok(schedule) = RetrySchedule::new(self.min, self.max, self.factor, seed) {
            self.connection = ConnectionState::new(schedule, self.connection.healthy());
        }
        self.connected_at = None;
    }
}

/// Mirrors `state` into the [`crate::prometheus::ROUTE_UP`] gauge for `name`:
/// 1.0 while `state` is [`HealthState::Live`], 0.0 otherwise. Called
/// alongside every `route_handle.set_health(..)` in [`supervise_driver`] —
/// this is the one place that has both the route's name (for the label) and
/// every health transition, since [`RouteHandle`] itself doesn't carry its
/// own route name.
fn record_route_up(name: &str, state: HealthState) {
    let up = if state.is_serving() { 1.0 } else { 0.0 };
    metrics::gauge!(crate::prometheus::ROUTE_UP, "route" => name.to_string()).set(up);
}

/// A route that no longer exists must not stay `multimux_route_up == 1`: its
/// supervisor was stopped (or aborted) without ever reporting a final state,
/// so the gauge would otherwise keep the last value it was set to (audit
/// r07-O5, issue #1083). The metrics facade and the Prometheus exporter offer
/// no per-series removal, so the series stays — but at `0`, never reporting a
/// deleted route as healthy.
pub(crate) fn record_route_removed(name: &str) {
    record_route_up(name, HealthState::Failed);
    for gauge in [
        crate::prometheus::DVR_ARCHIVE_UNREADABLE,
        crate::prometheus::DVR_RECORDER_UNCREATABLE,
    ] {
        metrics::gauge!(gauge, "route" => name.to_string()).set(0.0);
    }
}

/// Bumps [`crate::prometheus::SOURCE_RECONNECTS_TOTAL`] for `name`: called
/// every time [`supervise_driver`]'s loop is about to retry after an attempt
/// ended (whether it ever reached [`HealthState::Live`] or failed outright) —
/// i.e. every transition into [`HealthState::Reconnecting`].
fn record_reconnect(name: &str) {
    metrics::counter!(crate::prometheus::SOURCE_RECONNECTS_TOTAL, "route" => name.to_string())
        .increment(1);
}

fn record_source_failure(name: &str, error: &MultimuxError) {
    let cause = if is_auth_failure(error) {
        "login_refused"
    } else if is_permanent_describe_not_found(error) {
        "not_found"
    } else if is_invalid_config(error) {
        "config"
    } else {
        "other"
    };
    metrics::counter!(
        crate::prometheus::SOURCE_FAILURES_TOTAL,
        "route" => name.to_string(),
        "cause" => cause,
    )
    .increment(1);
}

/// The retries of the DVR archives a route cannot record into.
struct ArchiveRepair {
    route: Arc<RouteHandle>,
    pace: Backoff,
    tried_at: Instant,
}

impl ArchiveRepair {
    /// Paced as the route's archive lock retries are; `None` without DVR.
    fn of(route: &Arc<RouteHandle>, healthy: Duration) -> Option<Self> {
        let config = route.dvr_config()?;
        let pace = Backoff::new(
            Duration::from_millis(config.lock_retry_first_ms),
            Duration::from_millis(config.lock_retry_max_ms),
            DEFAULT_BACKOFF_FACTOR,
            healthy,
        )
        .or_else(|_| Backoff::production_default(healthy))
        .ok()?;
        Some(Self {
            route: Arc::clone(route),
            pace,
            tried_at: Instant::now(),
        })
    }

    /// Waits until the source has to be opened again to record a program that
    /// is not recorded; for ever while there is none. The pace goes on from
    /// one repair to the next unless a healthy time lay between them.
    async fn needs_reopen(repair: Option<Self>) -> Option<Self> {
        let Some(mut repair) = repair else {
            return std::future::pending().await;
        };
        loop {
            repair.route.archive_fault().await;
            if repair.tried_at.elapsed() >= repair.pace.healthy() {
                repair.pace.reset();
            }
            tokio::time::sleep(repair.pace.next_delay()).await;
            let reopen = repair.route.retry_archives().await;
            repair.tried_at = Instant::now();
            if reopen {
                return Some(repair);
            }
        }
    }
}

/// Drives one route's ingest through a `media_plane`
/// `Dialer`/`Listener`/`IngestSession`/`IngestDriver` — the one supervisor
/// loop every input kind now uses (issue #805 tasks 2/4/5), including a
/// [`crate::registry::SchemeRegistry`]-registered `Custom` input factory
/// driving its own `Dialer`/`IngestSession` (see `examples/custom_scheme.rs`).
///
/// `attempt` is one full dial-through-disconnect cycle for this route's input
/// kind — a caller-supplied closure that closes over its own `*Route` config,
/// `media_plane::trunk::TrunkConfig`, and `media_plane::ingress::HandshakePolicy`,
/// and calls the matching `crate::source::*::run_*` entry point (or, for a
/// `Custom` factory's own driver loop, the equivalent hand-written attempt —
/// see [`crate::source::advance_route`]). Every in-tree entry point already
/// calls `advance_route` from inside its own drive loop: that is what flips
/// `route_handle` to [`HealthState::Live`] the moment the driver's session
/// establishes, and publishes each newly-announced program's `Trunk` into
/// `route_handle`'s registry (`RouteHandle::publish_program`) — the
/// ingest-side half of issue #805's registry reconciliation.
///
/// [`Backoff`] runs between attempts, reset only once an attempt actually
/// reached [`HealthState::Live`]; `record_route_up`/`record_reconnect` fire on
/// every transition; a shutdown `CancellationToken` is checked before
/// each attempt and around the backoff sleep so it cancels promptly.
///
/// # Why this reads `route_handle.health()` back, rather than being told
///
/// A driver-backed `run_*`/attempt fuses dial and drive into one call — there
/// is no externally-observable midpoint for this loop to hook `Live` onto
/// other than `route_handle`'s own health, which `attempt`'s inner
/// `report_driver_progress` call already sets. So this loop resets
/// `route_handle` to [`HealthState::Connecting`] before every attempt (so a
/// stale `Live` left over from a *previous* attempt can never be mistaken for
/// this one succeeding), then reads `route_handle.health()` back once
/// `attempt` returns to decide whether this attempt reached `Live` at all.
#[tracing::instrument(
    name = "route",
    skip(attempt, route_handle, backoff, name, cancel),
    fields(route = %name)
)]
pub async fn supervise_driver<F, Fut>(
    mut attempt: F,
    route_handle: Arc<RouteHandle>,
    backoff: Result<Backoff, InvalidBackoff>,
    name: String,
    cancel: tokio_util::sync::CancellationToken,
) where
    F: FnMut(Arc<RouteHandle>) -> Fut + Send + 'static,
    Fut: Future<Output = crate::Result<()>> + Send,
{
    let mut backoff = match backoff {
        Ok(backoff) => backoff,
        Err(error) => {
            tracing::error!(%error, "retry backoff has no schedule");
            return;
        }
    };
    tracing::info!("connecting");
    route_handle.set_health(HealthState::Connecting);
    record_route_up(&name, HealthState::Connecting);
    let mut attempt_no: u64 = 0;
    // Consecutive auth-rejected attempts since the last success (or the
    // last non-auth failure) — see `MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT`'s
    // doc (issue #957).
    let mut consecutive_auth_failures: u32 = 0;
    // Consecutive DESCRIBE-404 attempts, bounded like the auth path (issue
    // #1083, C3).
    let mut consecutive_describe_not_found: u32 = 0;
    let mut repair = std::pin::pin!(ArchiveRepair::needs_reopen(ArchiveRepair::of(
        &route_handle,
        backoff.healthy()
    )));

    loop {
        if cancel.is_cancelled() {
            break;
        }
        route_handle.set_health(HealthState::Connecting);

        // Race the in-flight attempt against cancellation (M6): a long-running
        // attempt (an established ingest session) must be abandoned when the
        // route is cancelled rather than awaited to its own end. The attempt
        // future is dropped here, which tears its driver down.
        let attempt_started = tokio::time::Instant::now();
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            r = attempt(route_handle.clone()) => Ok(r),
            repaired = &mut repair => Err(repaired),
        };
        route_handle.release_all_publishers();
        let result = match result {
            Ok(result) => result,
            Err(repaired) => {
                tracing::info!(
                    "a DVR archive can be used again; opening the source again to record above it"
                );
                repair.set(ArchiveRepair::needs_reopen(repaired));
                route_handle.set_health(HealthState::Reconnecting);
                record_reconnect(&name);
                continue;
            }
        };

        if result.is_ok() && route_handle.health() == HealthState::Ended {
            tracing::info!("source finished; serving what it published, not reconnecting");
            record_route_up(&name, HealthState::Ended);
            cancel.cancelled().await;
            break;
        }
        let reached_live = route_handle.health() == HealthState::Live;

        let described = result
            .as_ref()
            .err()
            .map(|e| route_handle.describe_source_error(e))
            .unwrap_or_default();
        match &result {
            Ok(()) if reached_live => tracing::info!("ingest ended after being live"),
            Ok(()) => {
                attempt_no += 1;
                tracing::warn!(attempt = attempt_no, "ended before ever becoming live");
            }
            Err(_) if reached_live => tracing::warn!(error = %described, "pipeline stopped"),
            Err(e) => {
                attempt_no += 1;
                route_handle.fail_source(&described);
                record_source_failure(&name, e);
                tracing::warn!(error = %described, attempt = attempt_no, "failed to connect");
            }
        }

        // Issue #957: a failure is only ever "permanent" (stop retrying,
        // mark the route Failed) if it happened *before* this attempt ever
        // reached Live — once Live, the credentials/URL already proved
        // good for this session, so a later disconnect is an ordinary
        // transient event like any other "reached_live" arm above, not a
        // reason to give up on the route.
        if let Err(e) = &result
            && !reached_live
        {
            if is_auth_failure(e) {
                consecutive_auth_failures += 1;
            } else {
                consecutive_auth_failures = 0;
            }
            if is_permanent_describe_not_found(e) {
                consecutive_describe_not_found += 1;
            } else {
                consecutive_describe_not_found = 0;
            }
            if is_invalid_config(e)
                || consecutive_describe_not_found > MAX_DESCRIBE_NOT_FOUND_BEFORE_PERMANENT
                || consecutive_auth_failures > MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT
            {
                tracing::error!(
                    error = %described,
                    attempts = attempt_no,
                    "permanent failure — giving up, not retrying (issue #957)"
                );
                route_handle.set_health(HealthState::Failed);
                record_route_up(&name, HealthState::Failed);
                return;
            }
        } else {
            consecutive_auth_failures = 0;
            consecutive_describe_not_found = 0;
        }

        if reached_live {
            if attempt_started.elapsed() >= backoff.healthy() {
                attempt_no = 0;
                backoff.reset();
            } else {
                attempt_no += 1;
            }
        } else {
            backoff.mark_connected(Instant::now());
        }
        route_handle.set_health(HealthState::Reconnecting);
        record_route_up(&name, HealthState::Reconnecting);
        record_reconnect(&name);

        if cancel.is_cancelled() {
            break;
        }

        let delay = backoff.next_delay();
        tracing::warn!(
            delay_ms = delay.as_millis() as u64,
            attempt = attempt_no,
            "reconnecting after backoff"
        );
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            repaired = &mut repair => repair.set(ArchiveRepair::needs_reopen(repaired)),
            () = cancel.cancelled() => {
                break;
            }
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;

    /// Audit r07-O1 (#1083): the stateless `delay_for_attempt` is the same
    /// series repeated `next()` calls produce, and stays total on hostile
    /// parameters instead of panicking in `Duration` arithmetic.
    ///
    /// The stateless view is the unjittered bound (`min * factor^attempt`,
    /// capped); the jittered series is the [`RetrySchedule`]'s, and its exact
    /// values are `multimux/tests/it/reconnect_policy.rs`'s job on a seeded
    /// schedule. This asserts the bound and totality instead.
    #[test]
    fn delay_for_attempt_stays_in_band_and_is_total() {
        let healthy = crate::config::DEFAULT_HEALTHY_CONNECTION;
        let backoff = Backoff::new(
            Duration::from_millis(500),
            Duration::from_secs(30),
            2.0,
            healthy,
        )
        .unwrap();
        for attempt in 0..40u32 {
            let d = backoff.delay_for_attempt(attempt);
            assert!(
                d >= Duration::from_millis(500) && d <= Duration::from_secs(30),
                "attempt {attempt}: {d:?} escaped [500ms, 30s]"
            );
        }
        // A hostile factor is refused rather than repaired into a shorter
        // series, and so is a minimum above the cap.
        for factor in [f64::NAN, f64::NEG_INFINITY, -2.0, 0.5] {
            assert!(
                Backoff::new(
                    Duration::from_secs(1),
                    Duration::from_secs(60),
                    factor,
                    healthy
                )
                .is_err(),
                "{factor}"
            );
        }
        assert_eq!(
            Backoff::new(
                Duration::from_secs(90),
                Duration::from_secs(60),
                2.0,
                healthy
            )
            .err(),
            Some(InvalidBackoff::CapBelowFloor {
                floor: Duration::from_secs(90),
                cap: Duration::from_secs(60),
            })
        );
    }

    /// The underlying schedule is deterministic under a fixed seed and the
    /// cap is answered without stepping a four-billion-item iterator.
    #[test]
    fn the_underlying_schedule_is_deterministic_under_a_seed() {
        let bl = Backoff::new(
            Duration::from_millis(500),
            Duration::from_secs(30),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .unwrap();
        assert!(bl.delay_for_attempt(u32::MAX) <= Duration::from_secs(30));
        assert!(bl.delay_for_attempt(6) <= Duration::from_secs(30));
        // The floor is honoured exactly on attempt 0.
        assert_eq!(bl.delay_for_attempt(0), Duration::from_millis(500));
    }

    /// Routes opened together must not reconnect in lockstep: every
    /// [`Backoff::new`] draws its own OS-entropy seed, which the jittered
    /// series (attempt 1 onward; attempt 0 is the floor by contract) exposes.
    #[test]
    fn fresh_backoffs_do_not_share_a_jitter_sequence() {
        let mut second_steps = std::collections::HashSet::new();
        for _ in 0..8 {
            let mut b = Backoff::new(
                Duration::from_millis(500),
                Duration::from_secs(30),
                2.0,
                crate::config::DEFAULT_HEALTHY_CONNECTION,
            )
            .unwrap();
            assert_eq!(b.next_delay(), Duration::from_millis(500));
            second_steps.insert(b.next_delay());
        }
        assert!(
            second_steps.len() > 1,
            "eight fresh backoffs all stepped identically: {second_steps:?}"
        );
    }

    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Tiny backoff for tests: keeps the whole suite fast regardless of how
    /// many reconnect cycles a test drives through.
    fn tiny_backoff() -> Backoff {
        Backoff::new(
            Duration::from_millis(1),
            Duration::from_millis(20),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .unwrap()
    }

    /// Polls `f` every millisecond until it returns `true` or `timeout`
    /// elapses, returning whether it succeeded — used instead of a fixed
    /// sleep so tests are both fast and not flaky under load.
    async fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if f() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// `next` grows towards the cap and stays inside the band — jittered, so
    /// the assertions are bounds, not exact values.
    #[test]
    fn backoff_grows_and_caps() {
        let mut b = Backoff::new(
            Duration::from_millis(10),
            Duration::from_millis(100),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .unwrap();
        for i in 0..8 {
            let d = b.next_delay();
            assert!(
                d >= Duration::from_millis(8) && d <= Duration::from_millis(100),
                "step {i}: {d:?} escaped [min*5/6, cap]"
            );
        }
        // At the cap the delay stays jittered inside `[max*5/6, max]`, never
        // collapsing to one constant.
        for _ in 0..8 {
            let d = b.next_delay();
            assert!(
                d >= Duration::from_millis(83) && d <= Duration::from_millis(100),
                "capped step {d:?} must stay jittered in [83ms, 100ms]"
            );
        }
    }

    /// A reset restarts the series at the floor: the next delay is exactly
    /// `min` again.
    #[test]
    fn backoff_reset_returns_to_min() {
        let mut b = Backoff::new(
            Duration::from_millis(10),
            Duration::from_millis(100),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .unwrap();
        let _ = b.next_delay();
        let _ = b.next_delay();
        b.reset();
        assert_eq!(
            b.next_delay(),
            Duration::from_millis(10),
            "back to min after reset"
        );
    }

    // --- issue #957: permanent vs. transient failure classification ---

    #[test]
    fn is_auth_failure_true_only_for_the_auth_variant() {
        assert!(is_auth_failure(&MultimuxError::Auth(
            broadcast_auth::Error::ChallengeParse(broadcast_auth::HttpAuthError::new(
                "DESCRIBE: 401 Unauthorized".into()
            ))
        )));
        assert!(!is_auth_failure(&MultimuxError::Connect {
            reason: "connect refused".into()
        }));
        assert!(!is_auth_failure(&MultimuxError::Protocol {
            phase: Phase::Describe,
            kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
        }));
    }

    #[test]
    fn is_permanent_describe_not_found_true_only_for_that_exact_shape() {
        assert!(is_permanent_describe_not_found(&MultimuxError::Protocol {
            phase: Phase::Describe,
            kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
        }));
        // Same status text on a different phase (e.g. SETUP) is not a wrong
        // URL path on DESCRIBE — must not be classified permanent.
        assert!(!is_permanent_describe_not_found(&MultimuxError::Protocol {
            phase: Phase::Setup,
            kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
        }));
        // A different status on DESCRIBE (e.g. a transient 503) must not be
        // classified permanent.
        assert!(!is_permanent_describe_not_found(&MultimuxError::Protocol {
            phase: Phase::Describe,
            kind: ProtocolFailure::Status(http::StatusCode::SERVICE_UNAVAILABLE),
        }));
        assert!(!is_permanent_describe_not_found(&MultimuxError::Auth(
            broadcast_auth::Error::ChallengeParse(broadcast_auth::HttpAuthError::new(
                "DESCRIBE: 401 Unauthorized".into()
            ))
        )));
    }

    /// An `attempt` that always fails the same way (never touching health) —
    /// standing in for a route whose DESCRIBE keeps getting the same
    /// rejection every single time, e.g. a permanently wrong password or URL.
    fn always_fails(
        err: fn() -> MultimuxError,
        call_count: Arc<AtomicUsize>,
    ) -> impl FnMut(
        Arc<RouteHandle>,
    ) -> std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
    + Send
    + 'static {
        move |_route_handle: Arc<RouteHandle>| {
            call_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Err(err()) })
        }
    }

    /// A route whose input run ends in a failure — the end a route's
    /// `damage_policy` gives an input at a refused report, proven end to end
    /// in `multimux/src/seam_tests/damage_policy.rs` — is restarted by the supervisor, and
    /// the route goes back to `Live` when a later attempt succeeds. The
    /// supervisor owns one route, so nothing else on the origin is touched.
    #[tokio::test]
    async fn an_input_whose_run_ends_at_a_failure_is_restarted() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempts = call_count.clone();
        let attempt = move |handle: Arc<RouteHandle>| {
            let n = attempts.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    // The first run ends in a failure, as a refused report
                    // ends a route's input run.
                    handle.set_health(HealthState::Live);
                    return Err(MultimuxError::Connect {
                        reason: "damage policy refused".to_string(),
                    });
                }
                // The restart is healthy and keeps running until cancelled.
                handle.set_health(HealthState::Live);
                std::future::pending::<()>().await;
                Ok(())
            })
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "damage-fail-route".to_string(),
            cancel.clone(),
        ));
        let restarted = wait_until(Duration::from_secs(5), || {
            call_count.load(Ordering::SeqCst) >= 2 && route.health() == HealthState::Live
        })
        .await;
        assert!(restarted, "the input must be restarted and come back Live");
        cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    }

    /// A source that fails instantly, over and over, is backed off by the
    /// configured schedule and never spins: every retry waits a real delay
    /// (paused virtual time, so a zero-wait loop would show gaps of zero).
    #[tokio::test(start_paused = true)]
    async fn an_instantly_failing_source_is_backed_off_not_spun() {
        const ATTEMPTS: usize = 12;
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default().with_target_duration(Duration::from_secs(1)),
        ));
        let stamps = Arc::new(parking_lot::Mutex::new(Vec::<tokio::time::Instant>::new()));
        let cancel = tokio_util::sync::CancellationToken::new();
        let attempt = {
            let (stamps, cancel) = (Arc::clone(&stamps), cancel.clone());
            move |_: Arc<RouteHandle>| {
                let (stamps, cancel) = (Arc::clone(&stamps), cancel.clone());
                Box::pin(async move {
                    let mut stamps = stamps.lock();
                    stamps.push(tokio::time::Instant::now());
                    if stamps.len() >= ATTEMPTS {
                        cancel.cancel();
                    }
                    Err(crate::MultimuxError::Connect {
                        reason: "refused at once".into(),
                    })
                })
                    as std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
            }
        };
        let backoff = Backoff::new(
            Duration::from_millis(100),
            Duration::from_secs(5),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .expect("valid backoff");
        supervise_driver(attempt, route, Ok(backoff), "spin".to_string(), cancel).await;
        let stamps = stamps.lock();
        assert_eq!(stamps.len(), ATTEMPTS);
        assert!(
            stamps.windows(2).all(|w| w[1] - w[0] > Duration::ZERO),
            "a retry must wait: {stamps:?}"
        );
        assert!(
            stamps[ATTEMPTS - 1] - stamps[0] >= Duration::from_secs(1),
            "the schedule grows, so a dozen retries take longer than a second"
        );
    }

    /// Biting test for issue #957's headline defect: a wrong password
    /// (`MultimuxError::Auth` on every attempt, verified against a real Axis
    /// camera as `Failed(Auth { reason: "DESCRIBE: Unauthorized" })`) must
    /// stop retrying after `MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT + 1` attempts
    /// and mark the route `Failed`, rather than retrying forever — the task
    /// itself must end with NO shutdown signal ever sent.
    ///
    /// MUTATION VERIFIED: removing the permanence block (`if let Err(e) =
    /// &result && ... return;`) so the loop falls straight through to
    /// the unconditional backoff+retry, i.e. the pre-fix behaviour) makes
    /// this test fail: the `tokio::time::timeout(..., handle)` on the join
    /// elapses (`Elapsed`) because the loop keeps retrying forever exactly
    /// as issue #957 reports, rather than the task ending on its own.
    /// Recompiled and re-ran to confirm that exact timeout, then restored
    /// the permanence block.
    #[tokio::test]
    async fn a_wrong_password_stops_retrying_after_the_bound_and_marks_the_route_failed() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempt = always_fails(
            || {
                MultimuxError::Auth(broadcast_auth::Error::ChallengeParse(
                    broadcast_auth::HttpAuthError::new("DESCRIBE: 401 Unauthorized".into()),
                ))
            },
            call_count.clone(),
        );
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        // HANG GUARD: must end on its own — no shutdown signal is ever sent
        // in this test, so a passing result here IS the proof the loop gave
        // up rather than retrying forever.
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect(
                "supervise_driver must return on its own once a permanent \
                 auth failure is declared, not retry forever",
            )
            .expect("supervise_driver task did not panic");

        assert_eq!(
            route.health(),
            HealthState::Failed,
            "a permanently wrong password must mark the route Failed"
        );
        assert_eq!(
            call_count.load(Ordering::SeqCst) as u32,
            MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT + 1,
            "must attempt exactly bound+1 times before declaring permanence"
        );
    }

    /// A route configuration the source refuses is permanent on the first attempt: retrying a bad
    /// config cannot succeed.
    #[tokio::test]
    async fn an_invalid_route_config_is_permanent_on_the_first_attempt() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempt = always_fails(
            || {
                crate::config::invalid(
                    crate::error::ConfigField::RoutesInput,
                    "rtp/udp: invalid config: udp.sdp",
                )
            },
            call_count.clone(),
        );
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            tokio_util::sync::CancellationToken::new(),
        ));
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("an invalid config must end the supervisor, not be retried")
            .expect("supervise_driver task did not panic");
        assert_eq!(route.health(), HealthState::Failed);
        assert_eq!(call_count.load(Ordering::SeqCst), 1);
    }

    /// The DESCRIBE-404 counterpart: permanent on the very first attempt (no
    /// boot-transient tolerance needed — a wrong URL path doesn't fix itself
    /// on a reboot the way a not-yet-ready auth subsystem does).
    #[tokio::test]
    async fn a_describe_404_is_permanent_only_after_the_bound() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempt = always_fails(
            || MultimuxError::Protocol {
                phase: Phase::Describe,
                kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
            },
            call_count.clone(),
        );
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        tokio::time::timeout(Duration::from_secs(30), handle)
            .await
            .expect("supervise_driver must return on its own once the 404 bound is hit")
            .expect("supervise_driver task did not panic");

        assert_eq!(route.health(), HealthState::Failed);
        // Bounded like the auth path: the first is tolerated, so the attempt
        // count is exactly the bound plus one.
        assert_eq!(
            call_count.load(Ordering::SeqCst),
            (MAX_DESCRIBE_NOT_FOUND_BEFORE_PERMANENT + 1) as usize,
            "a persistent DESCRIBE 404 must be declared permanent after the bound, not on the  \
            first attempt"
        );
    }

    /// A relay that answers `404` on DESCRIBE a few times (its publisher is
    /// not up yet) and then succeeds must reach `Live` — never marked
    /// `Failed`. This is the scenario the bounded 404 exists for (issue
    /// #1083, C3).
    #[tokio::test]
    async fn a_describe_404_that_recovers_within_the_bound_reaches_live() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&call_count);
        let attempt = move |route_handle: Arc<RouteHandle>| {
            let seen = Arc::clone(&seen);
            async move {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    // Two transient 404s, then success.
                    return Err(MultimuxError::Protocol {
                        phase: Phase::Describe,
                        kind: ProtocolFailure::Status(http::StatusCode::NOT_FOUND),
                    });
                }
                route_handle.set_health(HealthState::Live);
                // Block forever so the supervisor observes Live and stops
                // counting attempts.
                std::future::pending::<Result<(), MultimuxError>>().await
            }
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-404-recovers".to_string(),
            cancel.clone(),
        ));

        let reached_live = wait_until(Duration::from_secs(10), || {
            route.health() == HealthState::Live
        })
        .await;
        assert!(
            reached_live,
            "a DESCRIBE 404 that recovers within the bound must reach Live, not Failed  \
            (health={:?})",
            route.health()
        );
        handle.abort();
    }

    /// The subtlety issue #957 explicitly calls out: a camera still booting
    /// can transiently answer 401 a few times before its auth subsystem is
    /// ready. As long as that recovers *within* the bound, the route must
    /// reach `Live` normally — never marked `Failed` — proving the bound
    /// doesn't misfire on the exact scenario it exists to tolerate.
    #[tokio::test]
    async fn an_auth_failure_that_recovers_within_the_bound_still_reaches_live() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        // Strictly fewer failures than the bound, so recovery must land
        // before permanence would ever be declared.
        let fail_times = (MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT - 1) as usize;
        let cc = call_count.clone();
        let attempt = move |route_handle: Arc<RouteHandle>| {
            let cc = cc.clone();
            Box::pin(async move {
                let n = cc.fetch_add(1, Ordering::SeqCst);
                if n < fail_times {
                    return Err(MultimuxError::Auth(broadcast_auth::Error::ChallengeParse(
                        broadcast_auth::HttpAuthError::new("DESCRIBE: 401 Unauthorized".into()),
                    )));
                }
                route_handle.set_health(HealthState::Live);
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(())
            }) as std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
        };
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        let reached_live = wait_until(Duration::from_secs(10), || {
            route.health() == HealthState::Live
        })
        .await;
        assert!(
            reached_live,
            "a camera recovering within the auth bound must still reach Live, not be given up on"
        );

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("supervise_driver returns promptly on shutdown")
            .expect("supervise_driver task did not panic");
    }

    /// A genuinely transient failure kind (e.g. `Connect`, standing in for a
    /// dropped TCP/DNS/TLS handshake) must keep retrying past the auth
    /// bound — the bound only ever applies to `MultimuxError::Auth`.
    #[tokio::test]
    async fn a_non_auth_failure_keeps_retrying_past_the_auth_bound() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempt = always_fails(
            || MultimuxError::Connect {
                reason: "connect refused".into(),
            },
            call_count.clone(),
        );
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        let exceeded_bound = wait_until(Duration::from_secs(10), || {
            call_count.load(Ordering::SeqCst) as u32 > MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT + 2
        })
        .await;
        assert!(
            exceeded_bound,
            "a non-auth failure must keep retrying past the auth-only bound"
        );
        assert_ne!(
            route.health(),
            HealthState::Failed,
            "a transient connect failure must never be marked permanent"
        );

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("supervise_driver returns promptly on shutdown")
            .expect("supervise_driver task did not panic");
    }

    /// A fake `attempt` closure: fails (`Err`, never touching health) the
    /// first `fail_times` calls, then on every call after that sets
    /// `route_handle` to `HealthState::Live`, holds it there for a real (if
    /// brief) wall-clock span (mirroring every real driver-backed `run_*`,
    /// which stays `Live` for the life of its connection rather than for a
    /// single synchronous instant — without a genuine `.await` point in
    /// between, an external poller could never observe `Live` before
    /// `supervise_driver`'s own loop immediately overwrites it with
    /// `Reconnecting` right after `attempt` returns), then ends cleanly
    /// (`Ok(())`) — standing in for a real ingest session that establishes,
    /// serves for a while, then disconnects.
    fn flaky_attempt(
        fail_times: usize,
        call_count: Arc<AtomicUsize>,
    ) -> impl FnMut(
        Arc<RouteHandle>,
    ) -> std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
    + Send
    + 'static {
        move |route_handle: Arc<RouteHandle>| {
            let call_count = call_count.clone();
            Box::pin(async move {
                let n = call_count.fetch_add(1, Ordering::SeqCst);
                if n < fail_times {
                    return Err(crate::MultimuxError::Connect {
                        reason: "flaky attempt: simulated failure".into(),
                    });
                }
                route_handle.set_health(HealthState::Live);
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(())
            })
        }
    }

    /// Biting test: an attempt that fails once, then reaches `Live`, then
    /// cleanly ends, must still bring (and keep bringing) the route up —
    /// health reaches `Live` after the failure, and the loop calls `attempt`
    /// again after the live attempt ends (proving both retry paths
    /// `supervise_driver`'s `match result { .. }` arms cover: "failed before
    /// ever live" and "ended after being live"). Reverting the loop to a
    /// one-shot (no retry at all) breaks both: the route would stay dead
    /// after the first failure, and would never be attempted a third time
    /// after the live attempt ends.
    ///
    /// MUTATION VERIFIED: changing `supervise_driver`'s loop so it `break`s
    /// immediately after any attempt that reached `Live` ends (instead of
    /// falling through to the backoff+retry at the bottom of the loop) makes
    /// this test fail: `assert!(call_count.load(Ordering::SeqCst) >= 3, ...)`
    /// fails, comparing the actual call count (2 — the failing attempt plus
    /// the one live attempt) against the required minimum of 3, because the
    /// loop never attempts again once an attempt has been live. Recompiled
    /// and re-run to confirm that exact assertion failure, then reverted.
    #[tokio::test]
    async fn reconnects_after_a_failing_attempt_reaches_live_and_retries_again_after_ending() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let attempt = flaky_attempt(1, call_count.clone());
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        // HANG GUARD (issue #807): `tiny_backoff` caps at 20ms and this needs
        // at most a couple of retries, so this normally resolves in well
        // under 100ms; `wait_until` polls every 1ms rather than sleeping a
        // fixed span, so raising this costs nothing when the state is
        // already reached. Only job: fail "never reaches Live" rather than
        // hang, not a timing claim.
        let reached_live = wait_until(Duration::from_secs(60), || {
            route.health() == HealthState::Live
        })
        .await;
        assert!(
            reached_live,
            "route must reach Live after one failing attempt"
        );

        // The live attempt (a 20ms sleep, above) ends and the loop must
        // retry a third time — proving the "ended after being live" arm
        // retries exactly like the "failed before ever live" arm already
        // proven above, not just once each.
        //
        // HANG GUARD (issue #807): same reasoning as `reached_live` above.
        let retried_again = wait_until(Duration::from_secs(60), || {
            call_count.load(Ordering::SeqCst) >= 3
        })
        .await;
        assert!(
            retried_again,
            "attempt must be called again after a live attempt ends"
        );

        cancel.cancel();
        // HANG GUARD (issue #807): shutdown with `tiny_backoff` (max 20ms)
        // means the loop is never sitting in a long sleep to cancel; this
        // normally returns in ~ms. Raised for load-tolerance -- only job is
        // to fail "task never returns" rather than hang.
        tokio::time::timeout(Duration::from_secs(60), handle)
            .await
            .expect("supervise_driver returns promptly on shutdown")
            .expect("supervise_driver task did not panic");
    }

    /// Biting test: firing shutdown must stop the loop promptly even
    /// mid-backoff, well under the (deliberately large, relative to the
    /// test) backoff cap — proving the sleep is cancellable, not a plain
    /// `tokio::time::sleep` the loop blindly awaits to completion.
    ///
    /// MUTATION VERIFIED: replacing `supervise_driver`'s cancellable
    /// `tokio::select! { () = tokio::time::sleep(delay) => {}, _ =
    /// shutdown.changed() => { break; } }` with a plain, un-cancellable
    /// `tokio::time::sleep(delay).await` makes this test fail:
    /// `.expect("supervise_driver must return promptly on shutdown, not
    /// after the 90s backoff")` panics on the `Err` from
    /// `tokio::time::timeout(Duration::from_secs(5), handle)`, i.e. a
    /// `Elapsed` timeout error, because the spawned task is still sleeping
    /// out its 90s backoff instead of observing shutdown. Recompiled and
    /// re-run to confirm that exact panic, then reverted.
    ///
    /// NOT a pure hang guard (issue #807): this assertion window must stay
    /// meaningfully smaller than the backoff length below, or a broken
    /// (non-cancellable) sleep would still pass by coincidence once the
    /// window is raised close to the backoff itself. The fix here is
    /// widening the GAP rather than the window alone: the backoff was raised
    /// from 10s/30s to 60s/90s (free to do — `tokio::time::timeout` still
    /// fires at the window's own bound regardless of how long the inner
    /// backoff is, so this does not slow down the failing case), and the
    /// window itself raised from 500ms to 5s for scheduling headroom, still
    /// 12x below the shortest backoff it must distinguish from.
    #[tokio::test]
    async fn shutdown_stops_supervise_driver_promptly_mid_backoff() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        // Always fails, so the loop is guaranteed to be sitting in the
        // backoff sleep (not mid-attempt) shortly after start.
        let attempt = flaky_attempt(usize::MAX, call_count);
        // A backoff far larger than the shutdown-stops-it assertion window
        // below: if shutdown didn't cancel the sleep, the timeout on the
        // join would fire first and this test would fail.
        let backoff = Backoff::new(
            Duration::from_secs(60),
            Duration::from_secs(90),
            2.0,
            crate::config::DEFAULT_HEALTHY_CONNECTION,
        )
        .unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();

        let handle = tokio::spawn(supervise_driver(
            attempt,
            route,
            Ok(backoff),
            "test-route".to_string(),
            cancel.clone(),
        ));

        // Give the loop a moment to fail its first attempt and enter the
        // (60s) backoff sleep.
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("supervise_driver must return promptly on shutdown, not after the 90s backoff")
            .expect("supervise_driver task did not panic");
    }

    /// M6: an in-flight attempt that never returns on its own must be
    /// ABANDONED when the route is cancelled — `supervise_driver` races the
    /// attempt against the token, so a cancelled route does not wait out an
    /// established ingest session. PRE-FIX: `attempt(...).await` was awaited
    /// unconditionally, so this would time out (the attempt never returns).
    #[tokio::test(start_paused = true)]
    async fn shutdown_abandons_an_in_flight_attempt() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();

        // An attempt that never returns.
        let attempt = |_r: Arc<RouteHandle>| {
            Box::pin(std::future::pending::<crate::Result<()>>())
                as std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
        };
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route,
            Backoff::new(
                Duration::from_secs(1),
                Duration::from_secs(30),
                2.0,
                crate::config::DEFAULT_HEALTHY_CONNECTION,
            )
            .map_err(|_| unreachable!()),
            "test-route".to_string(),
            cancel.clone(),
        ));

        // The loop is now parked in the never-returning attempt.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        cancel.cancel();

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("supervise_driver must abandon an in-flight attempt on cancel")
            .expect("supervise_driver task did not panic");
    }

    type BoxedAttempt = std::pin::Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>;

    const SHORT_LIFE: Duration = Duration::from_secs(1);
    const LONG_LIFE: Duration = Duration::from_secs(31);

    /// An attempt that reaches `Live`, lives for the next scripted span of
    /// simulated time, then ends cleanly. Records each attempt's start time.
    fn scripted_lives(
        lives: Vec<Duration>,
        starts: Arc<parking_lot::Mutex<Vec<tokio::time::Instant>>>,
    ) -> impl FnMut(Arc<RouteHandle>) -> BoxedAttempt + Send + 'static {
        move |route_handle: Arc<RouteHandle>| {
            let mut starts = starts.lock();
            let life = lives[starts.len().min(lives.len() - 1)];
            starts.push(tokio::time::Instant::now());
            Box::pin(async move {
                route_handle.set_health(HealthState::Live);
                tokio::time::sleep(life).await;
                Ok(())
            })
        }
    }

    async fn run_scripted(lives: Vec<Duration>, observe: Duration) -> Vec<(Duration, Duration)> {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let starts = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(supervise_driver(
            scripted_lives(lives.clone(), starts.clone()),
            route,
            Backoff::new(
                Duration::from_secs(1),
                Duration::from_secs(8),
                2.0,
                crate::config::DEFAULT_HEALTHY_CONNECTION,
            )
            .map_err(|_| unreachable!()),
            "test-route".to_string(),
            cancel.clone(),
        ));
        tokio::time::sleep(observe).await;
        cancel.cancel();
        handle.await.expect("supervisor did not panic");
        let starts = starts.lock().clone();
        starts
            .windows(2)
            .enumerate()
            .map(|(i, w)| {
                let life = lives[i.min(lives.len() - 1)];
                (life, (w[1] - w[0]).saturating_sub(life))
            })
            .collect()
    }

    /// The schedule yields `raw * uniform[0.5, 1.0)` in nanoseconds, so the
    /// true delay is in `[raw/2, raw)`. The paused tokio clock rounds every
    /// deadline up to a whole millisecond (`deadline_to_tick`), so a true
    /// 999.97 ms delay is observed as exactly 1 s: the observed band is the
    /// closed `[raw/2, raw]`.
    fn assert_in_band(delay: Duration, raw: Duration, what: &str) {
        assert!(
            delay >= raw / 2 && delay <= raw,
            "{what}: delay {delay:?} outside [{:?}, {raw:?}]",
            raw / 2
        );
    }

    /// F4(c): a source that goes live and ends within seconds, over and over,
    /// must back off 1, 2, 4, 8 s (then hold the cap), not restart the series
    /// at the floor on every short life.
    ///
    /// Revert-check: calling `backoff.reset()` on every `reached_live` makes
    /// the second delay land in [0.5 s, 1 s) and this fails.
    #[tokio::test(start_paused = true)]
    async fn short_lives_back_off_up_to_the_cap() {
        let delays = run_scripted(vec![SHORT_LIFE], Duration::from_secs(200)).await;
        let raws = [1, 2, 4, 8, 8, 8];
        assert!(delays.len() > raws.len(), "observed {delays:?}");
        for (k, raw) in raws.iter().enumerate() {
            assert_in_band(
                delays[k].1,
                Duration::from_secs(*raw),
                &format!("retry {k}"),
            );
        }
    }

    /// F4(c): only a life of at least `HEALTHY_LIFE` earns a backoff reset.
    ///
    /// Revert-check: never resetting makes the third delay land in [2 s, 4 s)
    /// and this fails; resetting on any life fails `short_lives_back_off_up_to_the_cap`.
    #[tokio::test(start_paused = true)]
    async fn a_long_life_resets_the_backoff() {
        let delays = run_scripted(
            vec![SHORT_LIFE, SHORT_LIFE, LONG_LIFE, SHORT_LIFE, SHORT_LIFE],
            Duration::from_secs(200),
        )
        .await;
        let raws = [1, 2, 1, 2];
        assert!(delays.len() >= raws.len(), "observed {delays:?}");
        for (k, raw) in raws.iter().enumerate() {
            assert_in_band(
                delays[k].1,
                Duration::from_secs(*raw),
                &format!("retry {k}"),
            );
        }
    }

    /// F4(a): a finite source that ends cleanly is served, not re-pulled.
    ///
    /// Revert-check: dropping the `HealthState::Ended` early-park in
    /// `supervise_driver` makes the attempt count climb past 1.
    #[tokio::test(start_paused = true)]
    async fn a_finite_source_that_ended_is_not_reconnected() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let call_count = Arc::new(AtomicUsize::new(0));
        let counter = call_count.clone();
        let attempt = move |route_handle: Arc<RouteHandle>| -> BoxedAttempt {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                route_handle.set_health(HealthState::Live);
                route_handle.set_health(HealthState::Ended);
                Ok(())
            })
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Ok(tiny_backoff()),
            "test-route".to_string(),
            cancel.clone(),
        ));
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(
            call_count.load(Ordering::SeqCst),
            1,
            "re-pulled a finite source"
        );
        assert_eq!(route.health(), HealthState::Ended);
        assert!(
            !handle.is_finished(),
            "the supervisor must stay parked, holding the route"
        );
        cancel.cancel();
        handle.await.expect("supervisor did not panic");
    }

    /// F4(b): a reconnect after the previous publisher's attempt ended must
    /// bind its fresh trunk, not be rejected as a second concurrent publisher.
    ///
    /// Revert-check: removing `release_all_publishers` from `supervise_driver`
    /// leaves the first trunk bound and this fails.
    #[tokio::test(start_paused = true)]
    async fn a_reconnect_after_a_publisher_ended_is_not_rejected_as_concurrent() {
        use media_plane::ingress::ProgramId;
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let trunks = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let recorded = trunks.clone();
        let attempt = move |route_handle: Arc<RouteHandle>| -> BoxedAttempt {
            let trunk = route_handle.publish_new_program(ProgramId::new(0));
            recorded.lock().push(trunk);
            Box::pin(async move {
                route_handle.set_health(HealthState::Live);
                tokio::time::sleep(SHORT_LIFE).await;
                Ok(())
            })
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(supervise_driver(
            attempt,
            route.clone(),
            Backoff::new(
                Duration::from_secs(1),
                Duration::from_secs(8),
                2.0,
                crate::config::DEFAULT_HEALTHY_CONNECTION,
            )
            .map_err(|_| unreachable!()),
            "test-route".to_string(),
            cancel.clone(),
        ));
        tokio::time::sleep(Duration::from_secs(60)).await;
        cancel.cancel();
        handle.await.expect("supervisor did not panic");
        let trunks = trunks.lock();
        assert!(trunks.len() >= 3, "expected several reconnects");
        let crate::route::ProgramResolution::Found(serving) =
            route.resolve_program(ProgramId::new(0))
        else {
            panic!("program must be served");
        };
        assert!(
            Arc::ptr_eq(&serving.trunk(), trunks.last().unwrap()),
            "the latest attempt's trunk must be the one served"
        );
    }

    /// Every reconnect bumps `multimux_source_reconnects_total{route}`, so an
    /// operator can see a source flapping.
    #[test]
    fn a_reconnect_bumps_the_route_counter() {
        let route = format!("metric-reconnect-{}", std::process::id());
        crate::prometheus::install();
        record_reconnect(&route);
        record_reconnect(&route);
        let rendered = crate::prometheus::install().render();
        let line = rendered
            .lines()
            .find(|line| {
                line.starts_with(crate::prometheus::SOURCE_RECONNECTS_TOTAL)
                    && line.contains(&format!("route=\"{route}\""))
            })
            .unwrap_or_else(|| panic!("no reconnect series for {route} in {rendered}"));
        assert_eq!(
            line.rsplit(' ').next().and_then(|v| v.parse::<f64>().ok()),
            Some(2.0),
            "{line}"
        );
    }
}
