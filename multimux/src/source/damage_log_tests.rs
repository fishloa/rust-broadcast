//! The log of an input's damage reports (#5173) through `advance_route`, with the log captured:
//! each report is counted, the first of a kind on a route is logged at once, the rest of an
//! interval is one line with a count for each kind, and what is left ends the pull.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::stage::{Demand, Instant, Stage};
use media_plane::ingress::{IngestDriver, IngestSession, ProgramId, SessionEvent};
use media_plane::ts_session::test_support::{handshake, trunk_config};

use crate::route::{RouteConfig, RouteHandle};
use crate::source::{DriverProgress, advance_route};
use crate::testutil::rendered_total;

const INTERVAL: Duration = Duration::from_secs(10);
const SECOND: u64 = 1_000_000_000;

type Queue = Arc<Mutex<VecDeque<Damage>>>;

struct Reports(Queue);

impl Stage for Reports {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, _input: &[u8], _now: Instant) -> Result<(), Infallible> {
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        let damage = self.0.lock().ok()?.pop_front()?;
        Some(SessionEvent::damage(Some(ProgramId::new(1)), damage))
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next { hint: 1 }
    }
}

impl IngestSession for Reports {
    type Request = bytes::Bytes;
}

#[derive(Clone, Default)]
pub(crate) struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut inner) = self.0.lock() {
            inner.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;

    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

impl Capture {
    pub(crate) fn all_lines(&self) -> Vec<String> {
        let bytes = self.0.lock().map(|b| b.clone()).unwrap_or_default();
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn lines(&self) -> Vec<String> {
        self.all_lines()
            .into_iter()
            .filter(|l| l.contains("input damage"))
            .collect()
    }
}

struct Pull {
    queue: Queue,
    driver: IngestDriver<Reports>,
    route: Arc<RouteHandle>,
    progress: DriverProgress,
}

fn lost(what: &'static str) -> Damage {
    Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, what)
}

fn skipped(what: &'static str) -> Damage {
    Damage::new(DamageKind::TrackDropped, Severity::Degraded, what)
}

impl Pull {
    fn new(name: &str) -> Self {
        let queue = Queue::default();
        let route = Arc::new(
            RouteHandle::new(RouteConfig::default().with_damage_log_interval(INTERVAL))
                .with_name(name.to_string()),
        );
        let driver = IngestDriver::new(
            Reports(Arc::clone(&queue)),
            crate::source::base_ingest_config(handshake()).with_trunk(trunk_config()),
        );
        Self {
            queue,
            driver,
            route,
            progress: DriverProgress::new(),
        }
    }

    async fn report(&mut self, at_secs: u64, reports: impl IntoIterator<Item = Damage>) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.extend(reports);
        }
        self.driver
            .feed(b"x", Instant::from_nanos(at_secs * SECOND));
        advance_route(&mut self.driver, &self.route, &mut self.progress).await;
    }
}

/// With a single subscriber alive, `tracing` asks only the current thread's when
/// a log line is first reached, so another test reaching it first turns it off
/// for this one too. A second subscriber makes it ask every one.
static SECOND_SUBSCRIBER: std::sync::LazyLock<tracing::Dispatch> = std::sync::LazyLock::new(|| {
    tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish(),
    )
});

pub(crate) fn capture() -> (Capture, tracing::subscriber::DefaultGuard) {
    std::sync::LazyLock::force(&SECOND_SUBSCRIBER);
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_ansi(false)
        .without_time()
        .finish();
    (capture, tracing::subscriber::set_default(subscriber))
}

#[tokio::test]
async fn a_flood_of_one_kind_is_one_line_and_one_summary_and_every_report_is_counted() {
    crate::prometheus::install();
    let (log, _guard) = capture();
    let mut pull = Pull::new("flood");
    pull.report(0, (0..1000).map(|_| lost("a unit"))).await;
    assert_eq!(log.lines().len(), 1, "{:?}", log.lines());
    pull.report(5, (0..1000).map(|_| lost("a unit"))).await;
    assert_eq!(
        log.lines().len(),
        1,
        "inside the interval: {:?}",
        log.lines()
    );
    pull.report(11, [lost("a unit")]).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[1].contains("total=2000"), "{}", lines[1]);
    assert!(lines[1].contains("x2000"), "{}", lines[1]);
    assert_eq!(
        rendered_total("multimux_source_damage_total", "flood"),
        Some(2001.0)
    );
}

#[tokio::test]
async fn each_kind_is_logged_at_once_and_counted_in_the_summary_on_its_own() {
    let (log, _guard) = capture();
    let mut pull = Pull::new("kinds");
    pull.report(0, [lost("a unit"), skipped("a track")]).await;
    assert_eq!(log.lines().len(), 2, "{:?}", log.lines());
    pull.report(1, (0..3).map(|_| lost("a unit"))).await;
    pull.report(2, (0..5).map(|_| skipped("a track"))).await;
    pull.report(12, []).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[2].contains("total=8"), "{}", lines[2]);
    assert!(
        lines[2].contains("x3") && lines[2].contains("x5"),
        "{}",
        lines[2]
    );
}

#[tokio::test]
async fn two_routes_each_log_the_first_of_a_kind_and_keep_their_own_counts() {
    let (log, _guard) = capture();
    let mut a = Pull::new("route-a");
    let mut b = Pull::new("route-b");
    a.report(0, (0..4).map(|_| lost("a unit"))).await;
    b.report(0, (0..2).map(|_| lost("a unit"))).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("route-a") && lines[1].contains("route-b"));
    a.report(11, []).await;
    b.report(11, []).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(
        lines[2].contains("route-a") && lines[2].contains("total=3"),
        "{}",
        lines[2]
    );
    assert!(
        lines[3].contains("route-b") && lines[3].contains("total=1"),
        "{}",
        lines[3]
    );
}

#[tokio::test]
async fn nothing_is_logged_for_a_quiet_interval_or_a_pull_with_nothing_to_report() {
    let (log, _guard) = capture();
    {
        let mut quiet = Pull::new("quiet");
        quiet.report(0, []).await;
        quiet.report(100, []).await;
    }
    assert!(log.lines().is_empty(), "{:?}", log.lines());
    let mut pull = Pull::new("gap");
    pull.report(0, [lost("a unit")]).await;
    pull.report(11, []).await;
    pull.report(50, []).await;
    pull.report(100, []).await;
    assert_eq!(
        log.lines().len(),
        1,
        "no report repeated, none summarised: {:?}",
        log.lines()
    );
}

#[tokio::test]
async fn what_is_left_when_the_pull_ends_is_logged_once() {
    let (log, _guard) = capture();
    {
        let mut pull = Pull::new("end");
        pull.report(0, (0..7).map(|_| lost("a unit"))).await;
        assert_eq!(log.lines().len(), 1);
    }
    let lines = log.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[1].contains("end of the pull") && lines[1].contains("total=6"),
        "{}",
        lines[1]
    );
}

#[tokio::test]
async fn each_interval_summarises_only_its_own_reports() {
    let (log, _guard) = capture();
    let mut pull = Pull::new("intervals");
    pull.report(0, (0..4).map(|_| lost("a unit"))).await;
    pull.report(11, []).await;
    pull.report(12, (0..3).map(|_| lost("a unit"))).await;
    assert_eq!(
        log.lines().len(),
        2,
        "the next interval has not ended: {:?}",
        log.lines()
    );
    pull.report(23, []).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[1].contains("total=3"), "{}", lines[1]);
    assert!(lines[2].contains("total=3"), "{}", lines[2]);
}
