use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use broadcast_core::ids::TrackId;
use bytes::Bytes;
use media_plane::trunk::{RetentionClass, Trunk};
use tokio_util::sync::CancellationToken;
use transmux::ir::{CodecConfig, DataCarriage, DataIdentity, Sample, TrackSpec};

use super::status::{PushOutputStatus, PushState};
use super::*;

const WAIT: Duration = Duration::from_secs(10);
const MESSAGE_LEN: usize = 188;
const SECRET_URL: &str = "scripted://admin:hunter2@push.example/live/STREAMKEY123?token=abc";

#[derive(Default)]
struct Script {
    connect_fails: AtomicBool,
    setup_fails: AtomicBool,
    write_fails: AtomicU32,
    written: AtomicU32,
}

#[derive(Clone)]
struct ScriptConfig(Arc<Script>);

struct ScriptTransport {
    script: Arc<Script>,
    muxer: ScriptMuxer,
}

struct ScriptMuxer;

impl MediaMuxer for ScriptMuxer {
    fn set_tracks(&mut self, _tracks: &[transmux::TrackSpec]) -> Result<(), SendMediaError> {
        Ok(())
    }

    fn encode_sample(
        &mut self,
        _track: TrackId,
        _sample: &Sample,
    ) -> Result<Vec<Bytes>, SendMediaError> {
        Ok(vec![Bytes::from(vec![0x47; MESSAGE_LEN])])
    }

    fn drain_ready(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
        Ok(Vec::new())
    }

    fn finish(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
        Ok(Vec::new())
    }

    fn discontinuity(&mut self) -> Result<Vec<Bytes>, SendMediaError> {
        Ok(Vec::new())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ScriptError(String);

#[async_trait::async_trait]
impl PushTransport for ScriptTransport {
    type Config = ScriptConfig;
    type Error = ScriptError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        if config.0.connect_fails.load(Ordering::Relaxed) {
            return Err(ScriptError(format!("cannot reach {url}")));
        }
        Ok(ScriptTransport {
            script: Arc::clone(&config.0),
            muxer: ScriptMuxer,
        })
    }

    async fn setup(&mut self, _tracks: &[transmux::TrackSpec]) -> Result<(), Self::Error> {
        if self.script.setup_fails.load(Ordering::Relaxed) {
            return Err(ScriptError("the target refused the stream".to_owned()));
        }
        Ok(())
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
        let failures = self.script.write_fails.load(Ordering::Relaxed);
        if failures > 0 {
            self.script
                .write_fails
                .store(failures - 1, Ordering::Relaxed);
            return Err(ScriptError("the write failed".to_owned()));
        }
        self.script.written.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        Some(&mut self.muxer)
    }

    fn close(&mut self) {}
}

fn data_spec() -> TrackSpec {
    TrackSpec::new(
        TrackId::new(1),
        test_harness::values::timescale(90_000),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    )
}

fn trunk() -> Arc<Trunk> {
    let trunk = Trunk::new(crate::source::base_trunk_config());
    trunk
        .writer()
        .expect("the trunk has a writer")
        .set_tracks(vec![data_spec()]);
    trunk
}

fn publish(trunk: &Arc<Trunk>, n: usize) {
    let writer = trunk.writer().expect("writer");
    for _ in 0..n {
        let sample = Sample::new(Bytes::from(vec![1u8; 4]), Some(0), Some(0), None, true)
            .expect("a valid sample");
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
    }
}

fn fast() -> broadcast_net::backoff::ReconnectPolicy {
    broadcast_net::backoff::ReconnectPolicy::doubling(
        Duration::from_millis(20),
        Duration::from_millis(40),
        broadcast_net::backoff::RetryLimit::Forever,
    )
}

#[derive(Clone)]
struct Ctx {
    status: Arc<PushOutputStatus>,
    script: Arc<Script>,
    trunk: Arc<Trunk>,
}

async fn run_with<F, Fut>(route: &str, script: Script, body: F)
where
    F: FnOnce(Ctx) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    crate::prometheus::install();
    let ctx = Ctx {
        status: PushOutputStatus::new(route, "srt_push", 2),
        script: Arc::new(script),
        trunk: trunk(),
    };
    let cancel = CancellationToken::new();
    let push = drive_push_reporting::<ScriptTransport>(
        Arc::clone(&ctx.trunk),
        SECRET_URL.to_owned(),
        ScriptConfig(Arc::clone(&ctx.script)),
        fast(),
        cancel.clone(),
        Arc::clone(&ctx.status),
    );
    let body = async {
        body(ctx).await;
        cancel.cancel();
    };
    let (_, ()) = tokio::join!(push, body);
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "no {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn series(name: &str, route: &str, extra: &str) -> Option<f64> {
    let render = crate::prometheus::install().render();
    let route = format!("route=\"{route}\"");
    render
        .lines()
        .filter(|line| line.starts_with(name) && line.contains(&route) && line.contains(extra))
        .find_map(|line| line.rsplit(' ').next()?.parse().ok())
}

fn assert_no_secret(route: &str, status: &PushOutputStatus) {
    let render = crate::prometheus::install().render();
    let ours: String = render.lines().filter(|l| l.contains(route)).collect();
    let report = serde_json::to_string(&status.report()).expect("report");
    crate::testutil::assert_no_push_secret(&ours);
    crate::testutil::assert_no_push_secret(&report);
}

#[tokio::test]
async fn a_live_push_shows_its_state_and_counts_while_it_runs() {
    let route = "pushmet-live";
    run_with(route, Script::default(), |run| async move {
        until("connected", || run.status.state() == PushState::Live).await;
        publish(&run.trunk, 5);
        until("five samples sent", || run.status.report().units_sent >= 5).await;
        let report = run.status.report();
        assert_eq!(report.state, "live");
        assert_eq!(report.kind, "srt_push");
        assert_eq!(report.output, 2);
        assert!(report.bytes_sent >= 5 * MESSAGE_LEN as u64, "{report:?}");
        assert_eq!(report.reconnects, 0);
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"live\""),
            Some(1.0)
        );
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"backing_off\""),
            Some(0.0)
        );
        assert!(
            series(
                "multimux_push_output_units_sent_total",
                route,
                "output=\"2\""
            ) >= Some(5.0)
        );
        assert!(
            series(
                "multimux_push_output_bytes_sent_total",
                route,
                "kind=\"srt_push\""
            ) > Some(0.0)
        );
        assert_no_secret(route, &run.status);
    })
    .await;
}

#[tokio::test]
async fn a_dead_target_shows_as_backing_off_with_a_scrubbed_error() {
    let route = "pushmet-dead";
    let script = Script::default();
    script.connect_fails.store(true, Ordering::Relaxed);
    run_with(route, script, |run| async move {
        until("backing off", || {
            run.status.state() == PushState::BackingOff
        })
        .await;
        let report = run.status.report();
        assert!(report.last_error.is_some(), "{report:?}");
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"backing_off\""),
            Some(1.0)
        );
        assert_no_secret(route, &run.status);
        run.script.connect_fails.store(false, Ordering::Relaxed);
        publish(&run.trunk, 1);
        until("live again", || run.status.state() == PushState::Live).await;
    })
    .await;
}

#[tokio::test]
async fn a_target_that_refuses_the_stream_shows_as_refused() {
    let route = "pushmet-refused";
    let script = Script::default();
    script.setup_fails.store(true, Ordering::Relaxed);
    run_with(route, script, |run| async move {
        until("refused", || run.status.state() == PushState::Refused).await;
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"refused\""),
            Some(1.0)
        );
        assert!(
            run.status
                .report()
                .last_error
                .is_some_and(|e| e.contains("refused the stream"))
        );
        assert_no_secret(route, &run.status);
    })
    .await;
}

#[tokio::test]
async fn a_lost_connection_counts_a_reconnect() {
    let route = "pushmet-reconnect";
    let script = Script::default();
    script.write_fails.store(1, Ordering::Relaxed);
    run_with(route, script, |run| async move {
        until("connected", || run.status.state() == PushState::Live).await;
        publish(&run.trunk, 3);
        until("a reconnect", || run.status.report().reconnects >= 1).await;
        publish(&run.trunk, 3);
        until("live again", || run.status.state() == PushState::Live).await;
        assert!(
            series(
                "multimux_push_output_reconnects_total",
                route,
                "output=\"2\""
            ) >= Some(1.0)
        );
    })
    .await;
}

#[tokio::test]
async fn a_given_up_push_shows_as_given_up() {
    let route = "pushmet-given-up";
    let script = Script::default();
    script.connect_fails.store(true, Ordering::Relaxed);
    crate::prometheus::install();
    let status = PushOutputStatus::new(route, "srt_push", 0);
    let policy = broadcast_net::backoff::ReconnectPolicy::doubling(
        Duration::from_millis(5),
        Duration::from_millis(5),
        broadcast_net::backoff::RetryLimit::AtMost(2.try_into().expect("two")),
    );
    let _ = tokio::time::timeout(
        WAIT,
        drive_push_reporting::<ScriptTransport>(
            trunk(),
            SECRET_URL.to_owned(),
            ScriptConfig(Arc::new(script)),
            policy,
            CancellationToken::new(),
            Arc::clone(&status),
        ),
    )
    .await
    .expect("the push gives up");
    assert_eq!(status.state(), PushState::GivenUp);
    assert_eq!(
        series("multimux_push_output_state", route, "state=\"given_up\""),
        Some(1.0)
    );
}

#[tokio::test]
async fn a_removed_output_clears_its_series_and_a_replaced_one_keeps_them() {
    let route = "pushmet-retire";
    crate::prometheus::install();
    let old = PushOutputStatus::new(route, "rtmp_push", 0);
    assert_eq!(
        series("multimux_push_output_state", route, "state=\"connecting\""),
        Some(1.0)
    );
    let new = PushOutputStatus::new(route, "rtmp_push", 0);
    new.set_state(PushState::Live);
    old.retire();
    assert_eq!(
        series("multimux_push_output_state", route, "state=\"live\""),
        Some(1.0),
        "the replaced output's retirement must not clear its successor's series"
    );
    new.retire();
    for state in PushState::ALL {
        assert_eq!(
            series(
                "multimux_push_output_state",
                route,
                &format!("state=\"{}\"", state.name())
            ),
            Some(0.0),
            "{state:?}"
        );
    }
}
