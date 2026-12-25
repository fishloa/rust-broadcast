//! Audit T14 (#1142): a push destination's credentials (URL userinfo) and
//! stream key (path/query) must never reach a log line; the destination is
//! logged as `scheme://host[:port]/<redacted>`.
//!
//! A scoped subscriber (`tracing::subscriber::with_default`) captures this
//! test's own events on its own runtime's worker threads, so the assertion
//! reads exactly its five destinations and no other test's lines.

use std::time::Duration;

use crate::support::shared_it::nz;
use broadcast_net::backoff::ReconnectPolicy;
use media_plane::trunk::Trunk;
use multimux::config::PushFormat;
use multimux::push::{
    PushTransport, RtmpTransport, RtmpTransportConfig, RtspTransport, RtspTransportConfig,
    SrtTransport, SrtTransportConfig, UdpTransport, UdpTransportConfig, drive_push,
};
use rtmp_runtime::target::RtmpTarget;
use tokio_util::sync::CancellationToken;

/// A transport whose connect error echoes the URL it was given — the worst
/// case a real transport's `Display` could be.
struct EchoesTheUrl;

#[derive(Debug, thiserror::Error)]
#[error("cannot dial {0}")]
struct EchoError(String);

#[async_trait::async_trait]
impl PushTransport for EchoesTheUrl {
    type Config = ();
    type Error = EchoError;

    async fn connect(url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
        Err(EchoError(url.to_string()))
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
        Ok(())
    }

    fn close(&mut self) {}
}

const SECRETS: [&str; 6] = [
    "hunter2",
    "admin",
    "STREAMKEY123",
    "token=abc",
    "SECRETSTREAM",
    "SECRETPASS",
];

fn drive<T: PushTransport>(url: &str, config: T::Config) -> impl std::future::Future<Output = ()>
where
    T::Config: Send + 'static,
{
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(1))
            .with_sparse_capacity(nz(1))
            .with_segment_capacity(nz(1))
            .with_event_capacity(nz(1))
            .with_part_capacity(nz(1)),
    );
    let reconnect = ReconnectPolicy::doubling(
        Duration::from_millis(1),
        Duration::from_millis(1),
        broadcast_net::backoff::RetryLimit::Forever,
    )
    .with_limit(broadcast_net::backoff::RetryLimit::AtMost(
        std::num::NonZeroU32::new(2).unwrap(),
    ));
    let url = url.to_string();
    async move {
        tokio::time::timeout(
            Duration::from_secs(30),
            drive_push::<T>(
                trunk,
                url,
                config,
                PushFormat::Ts,
                reconnect,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("drive_push gives up after max_attempts");
    }
}

#[test]
fn push_logs_and_errors_never_contain_the_destination_secrets() {
    // A discarded `srt://` URL's destination is masked as a bare
    // `<redacted>` (the parser rejects an empty authority), so it carries no
    // host to filter on; its log lines are identified by their fixed
    // `error=` field instead.
    const ATTEMPTS: usize = 10;
    let srt_error = "error=io error during srt url: bad host";

    let _serial = crate::support::shared_it::tracing_lock();
    crate::support::shared_it::install_tracing_capture();
    crate::support::shared_it::clear_captured_events();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime");
    {
        runtime.block_on(async {
            // RTMP and RTSP against a port nothing listens on; SRT with an
            // invalid URL (the parse failure is the connect error); and a
            // transport whose error text echoes the whole URL.
            drive::<RtmpTransport>(
                "rtmp://admin:hunter2@127.0.0.1:1/app/STREAMKEY123?token=abc",
                RtmpTransportConfig::new(
                    RtmpTarget::parse(
                        "rtmp://admin:hunter2@127.0.0.1:1/app/STREAMKEY123?token=abc",
                    )
                    .expect("a valid test target"),
                    multimux::source::default_timeouts(),
                ),
            )
            .await;
            drive::<RtspTransport>(
                "rtsp://admin:hunter2@127.0.0.1:1/live/STREAMKEY123?token=abc",
                RtspTransportConfig::default(),
            )
            .await;
            drive::<SrtTransport>(
                "srt://?streamid=SECRETSTREAM&passphrase=SECRETPASS",
                SrtTransportConfig::default(),
            )
            .await;
            drive::<UdpTransport>(
                "udp://admin:hunter2@push.example:1/STREAMKEY123?token=abc",
                UdpTransportConfig::default(),
            )
            .await;
            drive::<EchoesTheUrl>(
                "rtmp://admin:hunter2@echo.example:1935/app/STREAMKEY123?token=abc",
                (),
            )
            .await;
        });
    }

    // The capture is process-wide, so other tests' events are in the buffer
    // too. Each event contributes one line: its message text followed by its
    // `name=value` fields (`url=…`, `error=…`). A line is this test's own when
    // it carries both the connect-failure message and one of this test's
    // destinations.
    let all = crate::support::shared_it::captured_events();
    let logs: String = all
        .split("message=")
        .skip(1)
        .filter(|line| {
            line.contains("push connect failed")
                && (line.contains("rtmp://127.0.0.1:1/")
                    || line.contains("rtsp://127.0.0.1:1/")
                    || line.contains("echo.example:1935")
                    || line.contains("udp://push.example:1/")
                    || line.contains(srt_error))
        })
        .collect();
    assert_eq!(
        logs.matches("push connect failed").count(),
        ATTEMPTS,
        "every transport's failed connect must be logged: {logs:?}"
    );
    assert!(logs.contains("rtmp://127.0.0.1:1/<redacted>"), "{logs}");
    assert!(logs.contains("rtsp://127.0.0.1:1/<redacted>"), "{logs}");
    assert!(
        logs.contains("rtmp://echo.example:1935/<redacted>"),
        "{logs}"
    );
    assert!(logs.contains(srt_error), "{logs}");
    for secret in SECRETS {
        assert!(!logs.contains(secret), "{secret} leaked into: {logs}");
    }
}

/// A push URL a config is refused for is not repeated in the error.
#[test]
fn a_refused_push_destination_is_not_repeated_in_the_config_error() {
    for (kind, url) in [
        ("srt_push", "srt://admin:hunter2@h h/?streamid=STREAMKEY123"),
        ("rtmp_push", "rtmp://admin:hunter2@h h/app/STREAMKEY123"),
        (
            "rtsp_push",
            "rtsp://admin:hunter2@h h/STREAMKEY123?token=abc",
        ),
        ("rtsp_push", "rtsp:admin:hunter2/STREAMKEY123?token=abc"),
        ("udp_push", "udp://admin:hunter2@h h/STREAMKEY123?token=abc"),
        (
            "udp_push",
            "udp://admin:hunter2@push.example:1/STREAMKEY123?token=abc",
        ),
        (
            "dashif_push",
            "http://admin:hunter2@h h/STREAMKEY123?token=abc",
        ),
        (
            "dashif_cmaf_push",
            "http://admin:hunter2@h h/STREAMKEY123?token=abc",
        ),
    ] {
        let config = serde_json::json!({
            "routes": [{
                "name": "cam",
                "input": {"type": "ts_udp", "addr": "127.0.0.1:1"},
                "outputs": [{kind: {"url": url}}],
            }],
        });
        let config: multimux::config::Config =
            serde_json::from_value(config).unwrap_or_else(|e| panic!("{kind}: {e}"));
        let error = match config.validate() {
            Ok(()) if kind == "rtmp_push" => continue,
            Ok(()) => panic!("{kind} accepts {url}"),
            Err(error) => format!("{error} {error:?} {:?}", config.routes),
        };
        for secret in SECRETS {
            assert!(!error.contains(secret), "{secret} leaked into: {error}");
        }
    }
}
