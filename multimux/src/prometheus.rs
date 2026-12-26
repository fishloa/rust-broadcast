//! Process-wide Prometheus metrics plumbing (issue #663, P1c).
//!
//! multimux records metrics throughout the crate via the `metrics` facade's
//! macros (`metrics::counter!`/`gauge!`/`histogram!`):
//!
//! - `multimux_route_up` (`ROUTE_UP`) — gauge, labels `route`: 1.0 while
//!   that route's [`crate::route::HealthState`] is `Live`, else 0.0. Set in
//!   `origin::supervisor::supervise_driver` alongside every
//!   `RouteHandle::set_health` call (the supervisor is the one place that
//!   both knows the route name and drives health transitions).
//! - `multimux_source_reconnects_total` (`SOURCE_RECONNECTS_TOTAL`) —
//!   counter, labels `route`: bumped once each time a route's supervisor loop
//!   re-enters `Reconnecting` (a lost connection or ended attempt about to be
//!   retried).
//! - `multimux_source_failures_total` (`SOURCE_FAILURES_TOTAL`) — counter,
//!   labels `route`, `cause`: attempts to open the source that failed before
//!   it delivered media. `cause` is `login_refused`, `not_found`, `config` or
//!   `other`; the text is in the log and in the admin API's `source_error`.
//! - `multimux_source_media_stalls_total` (`SOURCE_MEDIA_STALLS_TOTAL`) —
//!   counter, labels `route`: bumped once each time an HLS, DASH or Smooth
//!   pull has given no new media for longer than its read timeout while its
//!   manifests still arrive (an encoder pause). The attempt goes on.
//! - `multimux_active_blocking_requests` (`ACTIVE_BLOCKING_REQUESTS`) —
//!   gauge (no route label — the LL-HLS output's blocking-wait helpers don't
//!   currently know their own route name; see `output::hls`): count of
//!   LL-HLS blocking-reload/preload-hint requests (RFC 8216bis §6.2.5.2,
//!   §6.2.2) currently parked awaiting new data.
//! - `multimux_http_requests_total` / `multimux_http_request_duration_seconds`
//!   / `multimux_bytes_served_total` (`HTTP_REQUESTS_TOTAL` /
//!   `HTTP_REQUEST_DURATION_SECONDS` / `BYTES_SERVED_TOTAL`) — labels
//!   `route`, `path` (and `status` for the requests counter): recorded by
//!   `origin`'s HTTP middleware for every request the origin serves, root
//!   endpoints (`/metrics`, `/healthz`, `/readyz`) included.
//! - `multimux_parts_produced_total` / `multimux_segments_produced_total`
//!   (`PARTS_PRODUCED_TOTAL` / `SEGMENTS_PRODUCED_TOTAL`) — counters, labels
//!   `route`: bumped in `crate::source::segment::drive_program_segmenters`,
//!   the one place in the driver-backed architecture that actually turns raw
//!   samples into parts/segments, labelled by `RouteHandle::name()` (issue
//!   #809 — these two counters had no emitter at all since the media-plane
//!   port; see that issue and this crate's CHANGELOG for the history: they
//!   silently read zero for a while, which is worse than being entirely
//!   absent, before being deleted outright pending this fix).
//! - `multimux_dvr_si_errors_total` (`DVR_SI_ERRORS_TOTAL`) — counter, labels
//!   `route`: an EIT programme change the DVR recorder could not act on (the
//!   recorder retries it on the next feed; each failed attempt counts).
//! - `multimux_dvr_archive_read_errors_total`
//!   (`DVR_ARCHIVE_READ_ERRORS_TOTAL`) — counter, labels `route`: a catch-up
//!   request answered `500` because an archive period that may hold the
//!   resource could not be read.
//! - `multimux_dvr_archive_unreadable` (`DVR_ARCHIVE_UNREADABLE`) — gauge,
//!   labels `route`, for a route with DVR on: 1.0 while the route, or a program
//!   of it, is served and not recorded because an archive could not be read
//!   when it started, else 0.0.
//! - `multimux_dvr_recorder_uncreatable` (`DVR_RECORDER_UNCREATABLE`) — gauge,
//!   labels `route`, for a route with DVR on: 1.0 while the route, or a program
//!   of it, is served and not recorded because no recorder can be created (a
//!   directory that cannot be created, locked or listed), else 0.0.
//! - `multimux_whep_listening` (`WHEP_LISTENING`) — gauge, labels `route` and
//!   `listen`: 1.0 while a WHEP output accepts viewers on its address, 0.0
//!   while the address cannot be bound and is tried again.
//! - `multimux_dvr_archive_locked_total` (`DVR_ARCHIVE_LOCKED_TOTAL`),
//!   `multimux_dvr_gap_segments_total` (`DVR_GAP_SEGMENTS_TOTAL`) and
//!   `multimux_dvr_predecessor_flush_failed_total`
//!   (`DVR_PREDECESSOR_FLUSH_FAILED_TOTAL`) — counters, labels `route`: a
//!   recorder create refused by another holder of the archive lock, segments
//!   lost before the recorder consumed them, and a replaced program whose
//!   last segments could not be archived.
//! - `multimux_dvr_pin_rearmed_total` (`DVR_PIN_REARMED_TOTAL`) — counter,
//!   labels `route`: bumped on the DVR writer's `WriterEvent::Rearmed`
//!   each time an `ArchiveOverrun::StallIngest` pin is force-expired by the
//!   non-blocking safety valve and the recorder re-arms rather than
//!   stopping for good (only a `Terminate`-policy pin's own intended stop
//!   does that).
//!
//! - `multimux_ts_hls_non_idr_total` (`TS_HLS_NON_IDR_TOTAL`) — counter, labels
//!   `route`, `mode`: a `ts_hls` output waited past its bound for an IDR picture
//!   that never came (see `Route::ts_hls_idr_fallback`).
//! - `multimux_push_output_state` (`PUSH_OUTPUT_STATE`) — gauge, labels
//!   `route`, `kind`, `output`, `state`: for each push output of a route one
//!   series per `state` (`connecting`, `live`, `backing_off`, `refused`,
//!   `given_up`), `1.0` for the state the output is in and `0.0` for the
//!   others; all `0.0` once its route is removed or replaced. `kind` is the
//!   output type token (`srt_push`, `rtmp_push`, `rtsp_push`, `udp_push`,
//!   `dashif_cmaf_push`, `dashif_push`) and `output` its position in the
//!   route's `outputs`, so the series count is bounded by the configuration
//!   and no label holds a URL, host, path or key.
//! - `multimux_push_output_units_sent_total` /
//!   `multimux_push_output_units_dropped_total` /
//!   `multimux_push_output_bytes_sent_total` /
//!   `multimux_push_output_reconnects_total`
//!   (`PUSH_OUTPUT_UNITS_SENT_TOTAL` / `PUSH_OUTPUT_UNITS_DROPPED_TOTAL` /
//!   `PUSH_OUTPUT_BYTES_SENT_TOTAL` / `PUSH_OUTPUT_RECONNECTS_TOTAL`) —
//!   counters, labels `route`, `kind`, `output`: samples (segments for the
//!   DASH-IF pushes) delivered and dropped or given up, payload bytes
//!   delivered, and connections made again after the first.
//!
//! Cardinality is bounded on purpose: `route` is either a configured stream
//! name or the fixed token `"unknown"`, and `path` is one of a small fixed
//! set of kinds (`playlist`/`segment`/`part`/`init`/`metrics`/`health`/
//! `other`) — never a raw URI.
//!
//! [`install`] wires a single process-wide `metrics-exporter-prometheus`
//! recorder into the `metrics` facade's global recorder slot and hands back a
//! [`PrometheusHandle`] that renders the current snapshot as Prometheus text
//! exposition (served at `GET /metrics` by `origin::router`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};

/// Gauge: 1.0 while the labeled route's ingest health is `Live`, else 0.0.
/// Labels: `route`.
pub(crate) const ROUTE_UP: &str = "multimux_route_up";

/// Counter: incremented once each time a route's supervisor loop re-enters
/// `Reconnecting`. Labels: `route`.
pub(crate) const SOURCE_RECONNECTS_TOTAL: &str = "multimux_source_reconnects_total";

/// Counter: attempts to open a route's source that failed before it delivered
/// media. Labels: `route`, `cause` ([`crate::MultimuxError`]'s source cause:
/// `login_refused`, `not_found`, `config`, `other`).
pub(crate) const SOURCE_FAILURES_TOTAL: &str = "multimux_source_failures_total";

/// Counter: incremented once each time a segmented pull has given no new media
/// for longer than its read timeout. Labels: `route`.
pub(crate) const SOURCE_MEDIA_STALLS_TOTAL: &str = "multimux_source_media_stalls_total";

/// Gauge: count of LL-HLS blocking requests (media-playlist blocking reload,
/// or a preload-hinted part fetch) currently parked awaiting new data,
/// process-wide.
pub(crate) const ACTIVE_BLOCKING_REQUESTS: &str = "multimux_active_blocking_requests";

/// Counter: total HTTP requests served. Labels: `route`, `path`, `status`.
pub(crate) const HTTP_REQUESTS_TOTAL: &str = "multimux_http_requests_total";

/// Histogram: HTTP request duration, in seconds. Labels: `route`, `path`.
pub(crate) const HTTP_REQUEST_DURATION_SECONDS: &str = "multimux_http_request_duration_seconds";

/// Counter: total response bytes served. Labels: `route`, `path`.
pub(crate) const BYTES_SERVED_TOTAL: &str = "multimux_bytes_served_total";

/// Counter: total HTTP requests shed by the global concurrency bound before
/// they reached any route. Labels: `kind` (`ordinary` | `blocking_reload`).
/// Recorded inside `crate::origin::limit` because a shed request never
/// reaches `track_http` (layered inside the bound), so without this the
/// `503`s from overload are invisible in metrics (issue #1083, B).
pub(crate) const HTTP_SHED_TOTAL: &str = "multimux_http_shed_total";

/// Counter: total LL-HLS parts published into a route's `Trunk` by
/// `crate::source::segment::drive_program_segmenters`. Labels: `route`
/// (issue #809).
pub(crate) const PARTS_PRODUCED_TOTAL: &str = "multimux_parts_produced_total";

/// Counter: total segments published into a route's `Trunk` by
/// `crate::source::segment::drive_program_segmenters`. Labels: `route`
/// (issue #809).
pub(crate) const SEGMENTS_PRODUCED_TOTAL: &str = "multimux_segments_produced_total";

/// Counter: total times a route's DVR recorder re-armed its pinning
/// cursor after an `ArchiveOverrun::StallIngest` pin was force-expired by
/// the non-blocking safety valve (`ProgramSegmenter::drain_pending`'s
/// `expire_stalled_pins` call) — never a `Terminate`-policy pin's own
/// intended stop, which does not re-arm. Labels: `route`. Each increment
/// corresponds to a recording gap (`dvr_runtime::WriterEvent::Rearmed`)
/// whose size in segments is logged alongside it, not carried on this
/// counter itself (would need an unbounded-cardinality label or a second
/// counter this crate has no other use for).
pub(crate) const DVR_PIN_REARMED_TOTAL: &str = "multimux_dvr_pin_rearmed_total";

/// Counter: EIT programme changes the DVR recorder failed to act on (a period
/// roll that errored); the recorder keeps the change and retries it on the
/// next feed, and every failed attempt counts. Labels: `route`.
pub(crate) const DVR_SI_ERRORS_TOTAL: &str = "multimux_dvr_si_errors_total";

/// Gauge: 1.0 while a route, or a program of it, is served and not recorded
/// because a DVR archive could not be read when it started, else 0.0. Labels:
/// `route`.
pub(crate) const DVR_ARCHIVE_UNREADABLE: &str = "multimux_dvr_archive_unreadable";

/// Gauge: 1.0 while a route, or a program of it, is served and not recorded
/// because no DVR recorder can be created for it, else 0.0. Labels: `route`.
pub(crate) const DVR_RECORDER_UNCREATABLE: &str = "multimux_dvr_recorder_uncreatable";

/// Gauge: 1.0 while a WHEP output listens, 0.0 while its address cannot be
/// bound. Labels: `route`, `listen` (the configured address).
#[cfg(feature = "whep")]
pub(crate) const WHEP_LISTENING: &str = "multimux_whep_listening";

/// Counter: catch-up requests answered `500` because an archive period that
/// may hold the resource could not be read (an I/O failure or a rejected
/// playlist), as opposed to a resource that is absent. Labels: `route`.
pub(crate) const DVR_ARCHIVE_READ_ERRORS_TOTAL: &str = "multimux_dvr_archive_read_errors_total";

/// Counter: total times a route's DVR recorder was abandoned because a panic
/// during persist left its multi-step state suspect — continuing to persist
/// could write an archive whose playlist does not match its data. Labels: `route`. Recording stops for that route; this
/// counter is how an operator sees it (issue #1083, D3 / I1).
pub(crate) const DVR_FAILED_TOTAL: &str = "multimux_dvr_failed_total";

/// Counter: create attempts of a route's DVR recorder refused because another
/// recorder holds the archive directory's lock. Retried on a bounded backoff.
/// Labels: `route`.
pub(crate) const DVR_ARCHIVE_LOCKED_TOTAL: &str = "multimux_dvr_archive_locked_total";

/// Counter: segments the live ring evicted before the DVR recorder consumed
/// them (each a hole in the archive). Labels: `route`.
pub(crate) const DVR_GAP_SEGMENTS_TOTAL: &str = "multimux_dvr_gap_segments_total";

/// Counter: replaced programs whose last segments the DVR recorder could not
/// archive after a retry (they are lost). Labels: `route`.
pub(crate) const DVR_PREDECESSOR_FLUSH_FAILED_TOTAL: &str =
    "multimux_dvr_predecessor_flush_failed_total";

/// Counter: total TS samples dropped (oldest first) because the demux
/// replayed more pre-`TracksResolved` backlog than the ingest session's
/// bounded hold (`HeldLimits`) allows - a head
/// track that never resolves while others flow. Labels: none.
pub(crate) const TS_BACKLOG_DROPPED_TOTAL: &str = "multimux_ts_backlog_dropped_total";

/// Counter: damage reports a push's decode-order interleave made (samples
/// released out of order at its count limit, or a silent track given up on
/// past its lead bound). Labels: none.
pub(crate) const PUSH_INTERLEAVE_DAMAGE_TOTAL: &str = "multimux_push_interleave_damage_total";

/// Counter: one damage report an input's reader published — content the
/// viewer lost (`severity="degraded"`) or metadata it did not interpret
/// (`severity="informational"`), by the report's own kind and by the input
/// kind that read it. Labels: `route`, `source` (the input kind token, e.g.
/// `hls_pull`, `rtmp` — a fixed set, never a URL), `kind`, `severity`.
pub(crate) const SOURCE_DAMAGE_TOTAL: &str = "multimux_source_damage_total";

/// Counter: a classic-TS (`ts_hls`) output passed its IDR-wait bound without an
/// IDR picture, once per program. Labels: `route`, `mode` (`fell_back` = now
/// cutting on non-IDR random-access points, `awaiting` = fallback disabled,
/// serving nothing).
pub(crate) const TS_HLS_NON_IDR_TOTAL: &str = "multimux_ts_hls_non_idr_total";

/// Counter: a WHIP publisher or WHEP viewer whose DTLS handshake was refused
/// before it could run, by `reason`. `reason="unsupported_certificate_curve"`:
/// the peer's certificate key is on a curve the DTLS library cannot verify (a
/// GnuTLS-built ffmpeg offers P-224); `curve` names it. Labels: `protocol`
/// (`whip` or `whep`), `reason`, `curve`.
#[cfg(any(feature = "whip", feature = "whep"))]
pub(crate) const WEBRTC_DTLS_REFUSED_TOTAL: &str = "multimux_webrtc_dtls_refused_total";

/// The `reason` label of [`WEBRTC_DTLS_REFUSED_TOTAL`] for an unsupported
/// peer-certificate curve.
#[cfg(any(feature = "whip", feature = "whep"))]
pub(crate) const DTLS_REFUSED_UNSUPPORTED_CURVE: &str = "unsupported_certificate_curve";

/// Gauge: one series per `state` for each push output, `1.0` for its current
/// state. Labels: `route`, `kind`, `output`, `state`.
pub(crate) const PUSH_OUTPUT_STATE: &str = "multimux_push_output_state";

/// Counter: samples (segments for a DASH-IF push) a push output delivered.
/// Labels: `route`, `kind`, `output`.
pub(crate) const PUSH_OUTPUT_UNITS_SENT_TOTAL: &str = "multimux_push_output_units_sent_total";

/// Counter: samples (segments for a DASH-IF push) a push output dropped or
/// gave up. Labels: `route`, `kind`, `output`.
pub(crate) const PUSH_OUTPUT_UNITS_DROPPED_TOTAL: &str = "multimux_push_output_units_dropped_total";

/// Counter: payload bytes a push output delivered. Labels: `route`, `kind`,
/// `output`.
pub(crate) const PUSH_OUTPUT_BYTES_SENT_TOTAL: &str = "multimux_push_output_bytes_sent_total";

/// Counter: connections a push output made again after the first. Labels:
/// `route`, `kind`, `output`.
pub(crate) const PUSH_OUTPUT_RECONNECTS_TOTAL: &str = "multimux_push_output_reconnects_total";

static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

/// How often the recorder drains its histogram buckets into their summaries.
/// `metrics-exporter-prometheus` does this in `render()` or `run_upkeep()`;
/// with no upkeep and no (or slow) scraping, every request's sample stays
/// resident for good.
pub const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);

/// The one upkeep task, started by the first [`install`] that runs inside a
/// Tokio runtime.
static UPKEEP_STARTED: AtomicBool = AtomicBool::new(false);

/// Install the process-wide Prometheus recorder exactly once, returning a
/// clone of its handle on every call.
///
/// `metrics::set_global_recorder` can only succeed the *first* time it's called
/// in a process — every subsequent attempt errors. Every
/// [`crate::origin::AppState`] constructed in the same process (including many
/// independent `#[tokio::test]`s in this crate's own test binary, which all
/// share one process) calls this, so it must be idempotent: the [`OnceLock`]
/// installs the recorder on the first call and every call — first or not — gets
/// a clone of the same [`PrometheusHandle`], reading the one shared,
/// process-wide set of metrics.
///
/// Uses `build_recorder()` + `metrics::set_global_recorder` rather than
/// `PrometheusBuilder::install_recorder()`: the latter spawns a background
/// **upkeep thread** (non-daemon) that never exits, which keeps every process
/// alive and makes `cargo nextest` (one process per test) time out on *every*
/// test in this binary — including the pure-sync store tests. `build_recorder`
/// installs no thread. Periodic upkeep instead runs on the caller's Tokio
/// runtime, so it dies with that runtime.
pub fn install() -> PrometheusHandle {
    let handle = HANDLE
        .get_or_init(|| {
            let recorder = PrometheusBuilder::new().build_recorder();
            let handle = recorder.handle();
            metrics::set_global_recorder(recorder).expect(
                "installing the process-wide Prometheus recorder must succeed the one time \
                     `OnceLock::get_or_init` actually runs the closure",
            );
            handle
        })
        .clone();
    spawn_upkeep_once(handle.clone());
    handle
}

/// Start [`spawn_upkeep`] once, when a runtime is available. Called from an
/// async context (every listener) it starts the task; from a synchronous
/// test it is a no-op, and a later in-runtime call still starts it.
fn spawn_upkeep_once(handle: PrometheusHandle) {
    if UPKEEP_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if spawn_upkeep(handle).is_none() {
        UPKEEP_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Spawn the periodic upkeep task on the current runtime, or `None` outside
/// one. The task ends with the runtime.
fn spawn_upkeep(handle: PrometheusHandle) -> Option<tokio::task::JoinHandle<()>> {
    spawn_upkeep_with(UPKEEP_INTERVAL, move || handle.run_upkeep())
}

fn spawn_upkeep_with(
    interval: Duration,
    mut upkeep: impl FnMut() + Send + 'static,
) -> Option<tokio::task::JoinHandle<()>> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    Some(runtime.spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            upkeep();
        }
    }))
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    /// Biting test: `install()` must be callable more than once in the same
    /// process (as every `AppState::new` in this crate's test binary does)
    /// without panicking, and every call must return a handle backed by the
    /// *same* recorder — reverting to a bare (non-idempotent)
    /// `PrometheusBuilder::new().install_recorder().unwrap()` at every call
    /// site would panic on the second call in this process.
    #[test]
    fn install_is_idempotent_and_shares_one_recorder() {
        let a = install();
        let b = install();
        metrics::counter!("multimux_test_idempotent_probe").increment(1);
        // Both handles must observe the same increment, proving they read
        // the same underlying recorder rather than two independent ones.
        assert!(a.render().contains("multimux_test_idempotent_probe"));
        assert!(b.render().contains("multimux_test_idempotent_probe"));
    }

    /// The upkeep task calls its upkeep function on every interval, so the
    /// recorder's histogram buckets are drained even when nothing scrapes
    /// (audit 20 finding 22: with no upkeep, samples accumulate until a
    /// scrape, which may never come). MUTATION VERIFIED: a task that never
    /// calls `upkeep` leaves the counter at zero and the bounded wait fails.
    #[tokio::test]
    async fn the_upkeep_task_calls_upkeep_every_interval() {
        const INTERVAL: Duration = Duration::from_millis(5);
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&ticks);
        let task = spawn_upkeep_with(INTERVAL, move || {
            counted.fetch_add(1, Ordering::Relaxed);
        })
        .expect("a runtime is current");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while ticks.load(Ordering::Relaxed) < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "upkeep ran {} times",
                ticks.load(Ordering::Relaxed)
            );
            tokio::time::sleep(INTERVAL).await;
        }
        task.abort();
    }

    /// #3682: inside a runtime `install()` leaves the upkeep task started and
    /// `spawn_upkeep` yields a task handle; the guard flag is re-armed first so
    /// the assertion does not depend on test order.
    #[tokio::test]
    async fn install_starts_the_upkeep_task_inside_a_runtime() {
        UPKEEP_STARTED.store(false, Ordering::SeqCst);
        let handle = install();
        assert!(UPKEEP_STARTED.load(Ordering::SeqCst));
        let task = spawn_upkeep(handle).expect("a runtime is current");
        task.abort();
    }

    /// #3682: outside any runtime `spawn_upkeep` has nothing to spawn on and
    /// `spawn_upkeep_once` leaves the started flag clear so a later in-runtime
    /// call can still start it.
    #[test]
    fn upkeep_is_not_started_outside_a_runtime() {
        let handle = install();
        assert!(spawn_upkeep(handle.clone()).is_none());
        UPKEEP_STARTED.store(false, Ordering::SeqCst);
        spawn_upkeep_once(handle);
        assert!(!UPKEEP_STARTED.load(Ordering::SeqCst));
    }
}
