//! #5223: `dashif_push` and `dashif_cmaf_push` keep trying after the
//! receiver refused them, under the push reconnect policy, and start the
//! session again with the headers and current media once it accepts. A
//! scripted receiver on loopback answers each request as the test says.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use broadcast_net::backoff::{ReconnectPolicy, RetryLimit};
use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use transmux::ir::Sample;
use transmux::pipeline::TrackSpec;

const WAIT: Duration = Duration::from_secs(10);
const FIRST_TRACK: u32 = 1;
const FRAME_TICKS: i64 = 3000;
const KEY_EVERY: i64 = 30;
const FRAME_PERIOD: Duration = Duration::from_millis(15);
const SEGMENT_PERIOD: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Ok,
    Status(u16),
    AnswerBeforeBody(u16),
}

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    head: Vec<u8>,
    status: u16,
}

impl Seen {
    fn is_header(&self) -> bool {
        self.path.ends_with(".init") || self.head.get(4..8) == Some(b"ftyp")
    }

    fn accepted(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Clone)]
struct Receiver {
    mode: Arc<Mutex<Mode>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    addr: SocketAddr,
}

fn reserve() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
}

impl Receiver {
    fn start_at(addr: SocketAddr, mode: Mode) -> Self {
        let receiver = Self {
            mode: Arc::new(Mutex::new(mode)),
            seen: Arc::new(Mutex::new(Vec::new())),
            addr,
        };
        let listener = std::net::TcpListener::bind(addr).expect("rebind");
        listener.set_nonblocking(true).expect("nonblocking");
        let listener = tokio::net::TcpListener::from_std(listener).expect("listener");
        let task = receiver.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let task = task.clone();
                tokio::spawn(async move { task.serve(stream).await });
            }
        });
        receiver
    }

    fn start(mode: Mode) -> Self {
        Self::start_at(reserve(), mode)
    }

    fn set(&self, mode: Mode) {
        *self.mode.lock() = mode;
    }

    fn count(&self) -> usize {
        self.seen.lock().len()
    }

    fn since(&self, mark: usize) -> Vec<Seen> {
        self.seen.lock()[mark..].to_vec()
    }

    async fn serve(&self, mut stream: tokio::net::TcpStream) {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
        let path = head
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let length: usize = head
            .lines()
            .find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())?
            })
            .unwrap_or(0);
        let mode = *self.mode.lock();
        let status = match mode {
            Mode::Ok => 200,
            Mode::Status(status) | Mode::AnswerBeforeBody(status) => status,
        };
        if mode_reads_body(mode) {
            while buffer.len() < end + length {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                }
            }
        }
        self.seen.lock().push(Seen {
            path,
            head: buffer[end..].iter().take(8).copied().collect(),
            status,
        });
        let reply =
            format!("HTTP/1.1 {status} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

fn mode_reads_body(mode: Mode) -> bool {
    !matches!(mode, Mode::AnswerBeforeBody(_))
}

fn quick(limit: RetryLimit) -> ReconnectPolicy {
    ReconnectPolicy::doubling(
        Duration::from_millis(100),
        Duration::from_millis(400),
        limit,
    )
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "no {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct Interface2 {
    task: tokio::task::JoinHandle<()>,
    cancel: CancellationToken,
    publisher: tokio::task::JoinHandle<()>,
}

impl Drop for Interface2 {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
        self.publisher.abort();
    }
}

fn start_interface2(
    addr: SocketAddr,
    reconnect: ReconnectPolicy,
    status: Option<Arc<crate::push::status::PushOutputStatus>>,
) -> Interface2 {
    let trunk = media_plane::trunk::Trunk::new(
        crate::source::base_trunk_config().with_segment_capacity(test_harness::values::nz(64)),
    );
    let config = crate::push::dashif::sender_config(
        &crate::config::DashifPushSpec::new(format!(
            "http://admin:hunter2@{addr}/live/STREAMKEY123"
        )),
        jiff::Timestamp::from_second(1_765_000_000).expect("time"),
    )
    .expect("config");
    let cancel = CancellationToken::new();
    let client = crate::source::client_host::http_client().expect("client");
    let task = {
        let (trunk, cancel) = (Arc::clone(&trunk), cancel.clone());
        tokio::spawn(async move {
            crate::push::dashif::drive_dashif_push(
                &client,
                trunk,
                || Some(bytes::Bytes::from_static(b"init")),
                config,
                reconnect,
                cancel,
                crate::push::dashif::DamageLogging {
                    route: "push",
                    interval: Duration::from_secs(10),
                    status: status.as_deref(),
                },
            )
            .await;
        })
    };
    let publisher = {
        let trunk = Arc::clone(&trunk);
        tokio::spawn(async move {
            let writer = trunk.segment_writer().expect("segment writer");
            for seq in 1u32.. {
                let _ = writer.publish_segment(media_plane::trunk::SegmentEntry::new(
                    bytes::Bytes::from(vec![seq as u8; 16]),
                    media_plane::ids::SegmentSeq::new(seq),
                    SEGMENT_PERIOD,
                    broadcast_core::stage::Instant::from_millis(u64::from(seq) * 100),
                    false,
                ));
                tokio::time::sleep(SEGMENT_PERIOD).await;
            }
        })
    };
    Interface2 {
        task,
        cancel,
        publisher,
    }
}

fn cmaf_trunk() -> Arc<media_plane::trunk::Trunk> {
    let trunk = media_plane::trunk::Trunk::new(
        crate::source::base_trunk_config().with_timed_capacity(test_harness::values::nz(4096)),
    );
    let track = broadcast_core::ids::TrackId::new(FIRST_TRACK);
    trunk
        .writer()
        .expect("writer")
        .set_tracks(vec![TrackSpec::new(
            track,
            std::num::NonZeroU32::new(90_000).expect("timescale"),
            transmux::CodecConfig::Avc {
                config: isobmff::avc_config::AVCConfigurationBox::new(
                    isobmff::avc_config::AVCDecoderConfigurationRecord {
                        configuration_version: 1,
                        profile_indication: 0,
                        profile_compatibility: 0,
                        level_indication: 0,
                        length_size_minus_one: 3,
                        sps: Vec::new(),
                        pps: Vec::new(),
                        chroma_format: None,
                        bit_depth_luma_minus8: None,
                        bit_depth_chroma_minus8: None,
                        sps_ext: Vec::new(),
                    },
                ),
                width: 16,
                height: 16,
            },
        )]);
    trunk
}

fn start_cmaf(
    addr: SocketAddr,
    reconnect: ReconnectPolicy,
    status: Option<Arc<crate::push::status::PushOutputStatus>>,
) -> Interface2 {
    let trunk = cmaf_trunk();
    let spec = crate::config::DashifCmafPushSpec::new(format!(
        "http://admin:hunter2@{addr}/pp/STREAMKEY123/"
    ));
    let config = crate::push::cmaf::sender_config(&spec).expect("config");
    let cancel = CancellationToken::new();
    let client = crate::source::client_host::http_client().expect("client");
    let task = {
        let (trunk, cancel) = (Arc::clone(&trunk), cancel.clone());
        tokio::spawn(async move {
            crate::push::cmaf::drive_cmaf_push(
                &client,
                trunk,
                Duration::from_millis(500),
                config,
                reconnect,
                cancel,
                status.as_deref(),
            )
            .await;
        })
    };
    let publisher = {
        let trunk = Arc::clone(&trunk);
        tokio::spawn(async move {
            let writer = trunk.writer().expect("writer");
            let track = broadcast_core::ids::TrackId::new(FIRST_TRACK);
            for n in 0i64.. {
                let pts = n * FRAME_TICKS;
                let sample = Sample::new(
                    vec![0u8; 8],
                    Some(pts),
                    Some(pts),
                    Some(FRAME_TICKS as u32),
                    n % KEY_EVERY == 0,
                )
                .expect("sample");
                writer.publish(track, media_plane::trunk::RetentionClass::Timed, sample);
                tokio::time::sleep(FRAME_PERIOD).await;
            }
        })
    };
    Interface2 {
        task,
        cancel,
        publisher,
    }
}

#[derive(Clone, Copy, Debug)]
enum Output {
    Interface2,
    Cmaf,
}

fn start_output(output: Output, addr: SocketAddr, reconnect: ReconnectPolicy) -> Interface2 {
    match output {
        Output::Interface2 => start_interface2(addr, reconnect, None),
        Output::Cmaf => start_cmaf(addr, reconnect, None),
    }
}

const REFUSE_FOR: Duration = Duration::from_millis(1500);
const BRIEF_FAILURE: Duration = Duration::from_millis(500);
const MOST_REFUSED_ATTEMPTS: usize = 8;

async fn comes_back_after(output: Output, mode: Mode, auth: bool) {
    let receiver = Receiver::start(Mode::Ok);
    let push = start_output(output, receiver.addr, quick(RetryLimit::Forever));
    until("first upload", || {
        receiver.seen.lock().iter().filter(|s| s.accepted()).count() >= 3
    })
    .await;
    let refused_from = receiver.count();
    receiver.set(mode);
    if auth {
        tokio::time::sleep(REFUSE_FOR).await;
    } else {
        until("refused request", || {
            receiver.since(refused_from).iter().any(|s| !s.accepted())
        })
        .await;
        tokio::time::sleep(BRIEF_FAILURE).await;
    }
    let refused = receiver.since(refused_from);
    let tries = refused.iter().filter(|s| !s.accepted()).count();
    assert!(tries >= 1, "{output:?} {mode:?}: no request was refused");
    if auth {
        assert!(
            tries >= 2,
            "{output:?} {mode:?}: tried {tries} times in {REFUSE_FOR:?}: it stopped"
        );
        assert!(
            tries <= MOST_REFUSED_ATTEMPTS,
            "{output:?} {mode:?}: {tries} attempts in {REFUSE_FOR:?} is hammering"
        );
    }
    let accepted_from = receiver.count();
    receiver.set(Mode::Ok);
    until("upload after the receiver accepts again", || {
        receiver
            .since(accepted_from)
            .iter()
            .filter(|s| s.accepted())
            .count()
            >= 3
    })
    .await;
    let after: Vec<Seen> = receiver
        .since(accepted_from)
        .into_iter()
        .filter(Seen::accepted)
        .collect();
    if auth {
        assert!(
            after[0].is_header(),
            "{output:?} {mode:?}: the first thing a receiver that may have lost its state gets is a header: {after:?}"
        );
    }
    drop(push);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interface2_comes_back_after_a_401() {
    comes_back_after(Output::Interface2, Mode::Status(401), true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interface2_comes_back_after_a_403() {
    comes_back_after(Output::Interface2, Mode::Status(403), true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmaf_comes_back_after_a_401() {
    comes_back_after(Output::Cmaf, Mode::Status(401), true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmaf_comes_back_after_a_403() {
    comes_back_after(Output::Cmaf, Mode::Status(403), true).await;
}

async fn other_failures(output: Output) {
    for mode in [
        Mode::Status(404),
        Mode::Status(410),
        Mode::Status(412),
        Mode::Status(500),
        Mode::Status(503),
        Mode::AnswerBeforeBody(400),
        Mode::AnswerBeforeBody(503),
    ] {
        comes_back_after(output, mode, false).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interface2_goes_on_after_every_other_failure() {
    other_failures(Output::Interface2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmaf_goes_on_after_every_other_failure() {
    other_failures(Output::Cmaf).await;
}

async fn connects_once_the_receiver_listens(output: Output) {
    let addr = reserve();
    let push = start_output(output, addr, quick(RetryLimit::Forever));
    tokio::time::sleep(Duration::from_millis(700)).await;
    let receiver = Receiver::start_at(addr, Mode::Ok);
    until("upload once the receiver listens", || {
        receiver.seen.lock().iter().filter(|s| s.accepted()).count() >= 3
    })
    .await;
    drop(push);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interface2_connects_once_the_receiver_listens() {
    connects_once_the_receiver_listens(Output::Interface2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmaf_connects_once_the_receiver_listens() {
    connects_once_the_receiver_listens(Output::Cmaf).await;
}

async fn gives_up_where_the_policy_does(output: Output) {
    let receiver = Receiver::start(Mode::Status(403));
    let attempts = std::num::NonZeroU32::new(2).expect("two");
    let push = start_output(output, receiver.addr, quick(RetryLimit::AtMost(attempts)));
    until("end of the output", || push.task.is_finished()).await;
    let tries = receiver.count();
    assert!(
        (2..=4).contains(&tries),
        "{output:?}: {tries} requests before giving up"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interface2_gives_up_where_the_policy_does() {
    gives_up_where_the_policy_does(Output::Interface2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmaf_gives_up_where_the_policy_does() {
    gives_up_where_the_policy_does(Output::Cmaf).await;
}

#[cfg(all(feature = "whip", feature = "whep"))]
mod reporting {
    use super::*;
    use crate::push::status::{PushOutputStatus, PushState};

    fn series(name: &str, route: &str, extra: &str) -> Option<f64> {
        let render = crate::prometheus::install().render();
        let route = format!("route=\"{route}\"");
        render
            .lines()
            .filter(|l| l.starts_with(name) && l.contains(&route) && l.contains(extra))
            .find_map(|l| l.rsplit(' ').next()?.parse().ok())
    }

    fn start_reporting(
        output: Output,
        route: &str,
        addr: SocketAddr,
        reconnect: ReconnectPolicy,
    ) -> (Interface2, Arc<PushOutputStatus>) {
        let kind = match output {
            Output::Interface2 => "dashif_push",
            Output::Cmaf => "dashif_cmaf_push",
        };
        crate::prometheus::install();
        let status = PushOutputStatus::new(route, kind, 1);
        let push = match output {
            Output::Interface2 => start_interface2(addr, reconnect, Some(Arc::clone(&status))),
            Output::Cmaf => start_cmaf(addr, reconnect, Some(Arc::clone(&status))),
        };
        (push, status)
    }

    fn no_secret(route: &str, status: &PushOutputStatus) {
        let render = crate::prometheus::install().render();
        let ours: String = render.lines().filter(|l| l.contains(route)).collect();
        crate::testutil::assert_no_push_secret(&ours);
        let report = serde_json::to_string(&status.report()).expect("report");
        crate::testutil::assert_no_push_secret(&report);
    }

    async fn counts_backs_off_and_comes_back(output: Output, route: &str) {
        let receiver = Receiver::start(Mode::Ok);
        let (push, status) =
            start_reporting(output, route, receiver.addr, quick(RetryLimit::Forever));
        until("segments sent", || status.report().units_sent >= 2).await;
        assert_eq!(status.state(), PushState::Live);
        assert!(status.report().bytes_sent > 0);
        assert!(
            series(
                "multimux_push_output_units_sent_total",
                route,
                "output=\"1\""
            ) >= Some(2.0)
        );
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"live\""),
            Some(1.0)
        );
        receiver.set(Mode::Status(503));
        until("backing off", || status.state() == PushState::BackingOff).await;
        assert!(
            status
                .report()
                .last_error
                .is_some_and(|e| e.contains("503"))
        );
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"backing_off\""),
            Some(1.0)
        );
        receiver.set(Mode::Ok);
        until("live again", || {
            status.state() == PushState::Live && status.report().reconnects >= 1
        })
        .await;
        assert!(
            series(
                "multimux_push_output_reconnects_total",
                route,
                "output=\"1\""
            ) >= Some(1.0)
        );
        no_secret(route, &status);
        drop(push);
        status.retire();
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"live\""),
            Some(0.0)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interface2_counts_backs_off_and_comes_back() {
        counts_backs_off_and_comes_back(Output::Interface2, "pushmet-i2").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cmaf_counts_backs_off_and_comes_back() {
        counts_backs_off_and_comes_back(Output::Cmaf, "pushmet-cmaf").await;
    }

    async fn refused_then_given_up(output: Output, route: &str) {
        let receiver = Receiver::start(Mode::Status(401));
        let (push, status) = start_reporting(
            output,
            route,
            receiver.addr,
            quick(RetryLimit::AtMost(3.try_into().expect("three"))),
        );
        until("refused", || {
            matches!(status.state(), PushState::Refused | PushState::GivenUp)
        })
        .await;
        assert!(
            status
                .report()
                .last_error
                .is_some_and(|e| e.contains("401"))
        );
        until("given up", || status.state() == PushState::GivenUp).await;
        assert_eq!(
            series("multimux_push_output_state", route, "state=\"given_up\""),
            Some(1.0)
        );
        no_secret(route, &status);
        drop(push);
        status.retire();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interface2_refused_then_given_up() {
        refused_then_given_up(Output::Interface2, "pushmet-i2-refused").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cmaf_refused_then_given_up() {
        refused_then_given_up(Output::Cmaf, "pushmet-cmaf-refused").await;
    }
}
