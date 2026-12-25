//! MPEG-2 Transport Stream over UDP ingest source: a UDP socket (unicast or multicast) driven by
//! a [`broadcast_client::Session`] in relay mode through the shared `crate::source::client_host`.
//!
//! The session decides the socket (bind, multicast join, `SO_RCVBUF`) and the host performs it;
//! TS alignment checks, demux and the programme split are the session's and `EventIngest`'s.

use std::convert::Infallible;
use std::num::NonZeroUsize;

use broadcast_client::{Config, SourceKind};
use tokio::net::UdpSocket;

use crate::error::{ConfigField, MultimuxError};
use crate::source::client_host::{EventIngest, SessionLabels, SessionStep, UdpHost};
use crate::source::{Source, Timeouts};

/// An MPEG-2 TS-over-UDP route: bind address (+ optional multicast group) —
/// no control plane, no out-of-band SDP (the PMT carries the track set
/// in-band, unlike raw RTP/UDP). Replaces the old (pre-5a) `TsUdpSource`;
/// [`run_ts_udp`] is the new `connect()`+`next_samples()` loop, now driving
/// [`media_plane::ingress::IngestDriver`] instead of hand-rolling its own
/// demux drain.
#[derive(Clone)]
pub struct TsUdpRoute {
    name: String,
    addr: String,
    /// Socket options for the bind (SP1.6), the multicast join included;
    /// the default reproduces the pre-SP1.6 bind except for the receive
    /// buffer, which the bind only requests when set.
    socket: broadcast_net::net::UdpOptions,
    timeouts: Timeouts,
    /// Config-supplied ceiling on one PID's in-progress PES unit; `None` (the
    /// demux default) is unlimited.
    max_pes_unit_bytes: Option<NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
    /// Sample bytes the session may hold queued for the host.
    live_event_queue_bytes: usize,
    /// A socket bound by the caller (SP7.1): a test binds `127.0.0.1:0`, reads
    /// the live address, and hands the socket in, so `bind` uses it directly
    /// and never races reserve-then-rebind. `None` (the production shape)
    /// makes `bind` bind `addr` itself.
    prebound: std::sync::Arc<parking_lot::Mutex<Option<UdpSocket>>>,
}

impl std::fmt::Debug for TsUdpRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TsUdpRoute")
            .field("name", &self.name)
            .field("addr", &self.addr)
            .field("socket", &self.socket)
            .field("max_pes_unit_bytes", &self.max_pes_unit_bytes)
            .finish()
    }
}

impl TsUdpRoute {
    /// Build a route descriptor.
    pub fn new(name: impl Into<String>, addr: impl Into<String>) -> Self {
        TsUdpRoute {
            name: name.into(),
            addr: addr.into(),
            socket: broadcast_net::net::UdpOptions::default(),
            timeouts: crate::source::default_timeouts(),
            max_pes_unit_bytes: None,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
            live_event_queue_bytes: crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES,
            prebound: std::sync::Arc::new(parking_lot::Mutex::new(None)),
        }
    }

    /// Build a route over an already-bound UDP socket (SP7.1): a test binds
    /// `127.0.0.1:0`, learns the port, and hands the socket in, rather than
    /// racing reserve-then-rebind. Mirrors
    /// `crate::source::whip::WhipRoute::with_listener`.
    ///
    /// The supplied socket is used verbatim, so a multicast group cannot be
    /// joined on it: a socket option carrying a join (via
    /// [`Self::with_socket_options`]) makes [`run_ts_udp`] fail rather than
    /// silently ignore the group.
    pub fn with_socket(name: impl Into<String>, socket: UdpSocket) -> Self {
        let addr = socket
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "127.0.0.1:0".to_string());
        TsUdpRoute {
            name: name.into(),
            addr,
            socket: broadcast_net::net::UdpOptions::default(),
            timeouts: crate::source::default_timeouts(),
            max_pes_unit_bytes: None,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
            live_event_queue_bytes: crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES,
            prebound: std::sync::Arc::new(parking_lot::Mutex::new(Some(socket))),
        }
    }

    /// Set the UDP socket options applied at bind (SP1.6).
    #[must_use]
    pub fn with_socket_options(mut self, socket: broadcast_net::net::UdpOptions) -> Self {
        self.socket = socket;
        self
    }

    /// Overrides the default [`Timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Sets what the TS demuxer does with a damaged access unit.
    #[must_use]
    pub fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }

    /// Sets the config-supplied PES unit ceiling; `None` is unlimited.
    #[must_use]
    pub fn with_max_pes_unit_bytes(mut self, max: Option<NonZeroUsize>) -> Self {
        self.max_pes_unit_bytes = max;
        self
    }

    /// Sets the sample bytes the session may hold queued for the host, from
    /// the configuration.
    #[must_use]
    pub fn with_live_event_queue_bytes(mut self, bytes: usize) -> Self {
        self.live_event_queue_bytes = bytes;
        self
    }
}

impl Source for TsUdpRoute {
    fn stream_name(&self) -> &str {
        &self.name
    }
}

impl TsUdpRoute {
    fn take_prebound(&self) -> Option<UdpSocket> {
        crate::source::udp::take_prebound(&self.prebound)
    }

    fn session_url(&self) -> Result<String, MultimuxError> {
        crate::source::udp::session_url("udp", &self.addr, self.socket.join.as_ref())
    }

    fn session_config(&self) -> Result<Config, MultimuxError> {
        let mut config = broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .into_relay();
        config.kind = SourceKind::Udp;
        config.max_queued_bytes = self.live_event_queue_bytes;
        config.ts_http.ts_demux =
            crate::source::ts_demux_limits(self.max_pes_unit_bytes, self.damaged_units);
        crate::source::udp::apply_socket_options(&mut config, &self.socket)?;
        Ok(config.with_timeouts(self.timeouts))
    }
}

/// Opens `route`'s socket through a relay-mode [`broadcast_client::Session`] and drives it until a
/// read stall (bounded by [`Timeouts::read_idle`]). Returns the error that ended the loop
/// (always a read-side error); the caller (the route supervisor) reconnects on it.
///
/// A caller-supplied pre-bound socket ([`TsUdpRoute::with_socket`]) is consumed **once**: the
/// first attempt uses it, and every later attempt (a reconnect after the read loop ends) binds
/// `route.addr` itself. The pre-bound socket exists only so a *test* can own the exact port for
/// its first attempt.
///
/// `route_handle` is the driver-backed registry side of issue #805 task 2 — see
/// `rtsp::run_rtsp`'s own doc for what `crate::source::report_driver_progress` does with it each
/// iteration.
pub async fn run_ts_udp(
    route: &TsUdpRoute,
    trunk_config: media_plane::trunk::TrunkConfig,
    handshake: media_plane::ingress::HandshakePolicy,
    route_handle: &std::sync::Arc<crate::route::RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
) -> MultimuxError {
    let prebound = route.take_prebound();
    if prebound.is_some()
        && let Some(join) = &route.socket.join
    {
        return crate::config::invalid(
            ConfigField::RoutesInputMulticastGroup,
            format!(
                "a pre-bound socket cannot join multicast group {}; drop the group, \
                 or let the route bind its own addr",
                join.group
            ),
        );
    }
    let (url, config) = match (route.session_url(), route.session_config()) {
        (Ok(url), Ok(config)) => (url, config),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let step = SessionStep::open(
        &url,
        config,
        None,
        SessionLabels::new(WHAT, route.timeouts),
        std::sync::Arc::clone(route_handle),
        true,
    );
    let mut step = match step {
        Ok(step) => step.with_udp(UdpHost {
            prebound,
            options: route.socket.clone(),
        }),
        Err(e) => return e,
    };
    let driver = media_plane::ingress::IngestDriver::new(
        EventIngest::new(),
        crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut sink = tokio::io::sink();
    crate::source::driver::run_ingest_scaffold(
        driver,
        route_handle,
        cancel,
        route.timeouts,
        &mut sink,
        &mut step,
        |never: Infallible| match never {},
    )
    .await
}

const WHAT: &str = "ts/udp";

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;
    use broadcast_core::ids::TrackId;
    use broadcast_net::net::{MulticastInterface, MulticastJoin, UdpOptions};
    use media_plane::trunk::SampleCursorItem;
    use media_plane::ts_session::test_support::{build_ts_bytes, handshake, trunk_config};
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    const QUEUE_BYTES: usize = 77;

    #[test]
    fn the_session_queue_is_the_routes_live_event_queue_bytes() {
        let route = TsUdpRoute::new("q", "127.0.0.1:0").with_live_event_queue_bytes(QUEUE_BYTES);
        assert_eq!(
            route.session_config().expect("config").max_queued_bytes,
            QUEUE_BYTES
        );
    }

    /// #5208: the session kept the preset's 15 s start timeout.
    #[tokio::test]
    async fn the_session_start_timeout_is_the_routes_connect_timeout() {
        const START: Duration = Duration::from_millis(700);
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let route = TsUdpRoute::with_socket("cam-ts", socket).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(START)
                .with_read_idle(Duration::from_secs(60)),
        );
        assert_eq!(
            route
                .session_config()
                .expect("config")
                .ts_http
                .start_timeout,
            START
        );
        let started = std::time::Instant::now();
        let error = tokio::time::timeout(
            Duration::from_secs(8),
            run_ts_udp(
                &route,
                trunk_config(),
                handshake(),
                &route_handle(),
                CancellationToken::new(),
            ),
        )
        .await
        .expect("a silent socket ends the run at the start timeout, not the preset's 15 s");
        assert!(matches!(error, MultimuxError::Connect { .. }), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    const TRUNK_WAIT: Duration = Duration::from_secs(10);

    fn route_handle() -> std::sync::Arc<crate::route::RouteHandle> {
        std::sync::Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ))
    }

    #[tokio::test]
    async fn loopback_udp_samples_land_in_trunk() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let addr = socket.local_addr().expect("local addr");
        let route = TsUdpRoute::with_socket("cam-ts", socket);
        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xAB, 60);
        let sender = UdpSocket::bind("127.0.0.1:0").await.expect("bind sender");
        let handle = route_handle();
        let cancel = CancellationToken::new();
        let run = tokio::spawn({
            let handle = std::sync::Arc::clone(&handle);
            let cancel = cancel.clone();
            async move { run_ts_udp(&route, trunk_config(), handshake(), &handle, cancel).await }
        });
        let send_task = tokio::spawn(async move {
            for _ in 0..200 {
                for chunk in ts_bytes.chunks(7 * 188) {
                    sender.send_to(chunk, addr).await.expect("send TS datagram");
                }
                tokio::task::yield_now().await;
            }
        });
        let trunk = tokio::time::timeout(TRUNK_WAIT, handle.await_first_trunk())
            .await
            .expect("the ingest must publish a trunk");
        let mut cursor = trunk.subscribe_from_backlog();
        let saw_sample = loop {
            if let Some(item) = cursor.poll() {
                if matches!(item, SampleCursorItem::Timed { .. }) {
                    break true;
                }
            } else if send_task.is_finished() {
                break false;
            } else {
                tokio::task::yield_now().await;
            }
        };
        cancel.cancel();
        send_task.abort();
        let ended = tokio::time::timeout(TRUNK_WAIT, run)
            .await
            .expect("a cancelled run must stop")
            .expect("run task");
        assert!(saw_sample, "expected at least one sample in the Trunk");
        assert!(matches!(ended, MultimuxError::Connect { .. }), "{ended:?}");
    }

    /// The `ts_udp` input kind's reader damage reaches the route's damage
    /// metric: a continuity gap in the datagrams is lost media, and the route
    /// renders the report labelled with the kind an operator configured.
    #[tokio::test]
    async fn a_continuity_gap_reaches_the_route_damage_metric() {
        const ROUTE: &str = "ts-udp-damage-probe";
        const KIND: &str = "ts_udp";
        const DAMAGE_WAIT: Duration = Duration::from_secs(10);
        crate::prometheus::install();
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let addr = socket.local_addr().expect("local addr");
        let route = TsUdpRoute::with_socket(ROUTE, socket);
        let mut ts_bytes = build_ts_bytes(TrackId::new(1), 0xAB, 60);
        // A whole packet missing leaves the stream aligned and skips one
        // continuity counter, the loss a UDP ingest actually sees.
        let packet = mpeg_ts::ts::TS_PACKET_SIZE;
        let victim = ts_bytes.len() / 2 / packet * packet;
        ts_bytes.drain(victim..victim + packet);
        let handle = std::sync::Arc::new(
            crate::route::RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_name(ROUTE)
            .with_input_kind(KIND),
        );
        let cancel = CancellationToken::new();
        let run = tokio::spawn({
            let handle = std::sync::Arc::clone(&handle);
            let cancel = cancel.clone();
            async move { run_ts_udp(&route, trunk_config(), handshake(), &handle, cancel).await }
        });
        let sender = UdpSocket::bind("127.0.0.1:0").await.expect("bind sender");
        let datagrams: Vec<Vec<u8>> = ts_bytes
            .chunks(7 * mpeg_ts::ts::TS_PACKET_SIZE)
            .map(<[u8]>::to_vec)
            .collect();
        for _ in 0..10 {
            for datagram in &datagrams {
                sender
                    .send_to(datagram, addr)
                    .await
                    .expect("send TS datagram");
            }
            tokio::task::yield_now().await;
        }
        let deadline = tokio::time::Instant::now() + DAMAGE_WAIT;
        let mut line = crate::testutil::rendered_line(
            "multimux_source_damage_total",
            &[("route", ROUTE), ("source", KIND)],
        );
        while line.is_none() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            line = crate::testutil::rendered_line(
                "multimux_source_damage_total",
                &[("route", ROUTE), ("source", KIND)],
            );
        }
        cancel.cancel();
        let _ = tokio::time::timeout(TRUNK_WAIT, run).await;
        assert!(
            line.is_some(),
            "a continuity gap must reach the route's damage metric"
        );
    }

    #[tokio::test]
    async fn a_source_that_goes_silent_fails_at_the_read_timeout() {
        const READ_TIMEOUT: Duration = Duration::from_secs(2);
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let route = TsUdpRoute::with_socket("cam-ts", socket).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(Duration::from_secs(5))
                .with_read_idle(READ_TIMEOUT),
        );
        let handle = route_handle();
        let error = tokio::time::timeout(
            Duration::from_secs(10),
            run_ts_udp(
                &route,
                trunk_config(),
                handshake(),
                &handle,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("the stall must end the run through the configured read timeout");
        match error {
            MultimuxError::Connect { reason } => {
                assert!(reason.contains("no data within"), "{reason}");
            }
            other => panic!("expected a stall error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn with_socket_is_consumed_once() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let addr = socket.local_addr().expect("local addr");
        let route = TsUdpRoute::with_socket("cam-ts", socket);
        let first = route.take_prebound().expect("the caller's socket");
        assert_eq!(first.local_addr().expect("addr"), addr);
        assert!(route.take_prebound().is_none());
    }

    #[tokio::test]
    async fn with_socket_rejects_a_configured_multicast_group() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let join = MulticastJoin::new("239.1.2.3".parse().unwrap());
        let route = TsUdpRoute::with_socket("cam-ts", socket)
            .with_socket_options(UdpOptions::new().with_join(join));
        let error = run_ts_udp(
            &route,
            trunk_config(),
            handshake(),
            &route_handle(),
            CancellationToken::new(),
        )
        .await;
        assert!(
            matches!(
                error,
                MultimuxError::ConfigInvalid { field, .. }
                    if field == ConfigField::RoutesInputMulticastGroup
            ),
            "got {error:?}"
        );
    }

    #[test]
    fn the_session_url_names_the_group_or_the_bind_address() {
        let unicast = TsUdpRoute::new("a", "127.0.0.1:5000");
        assert_eq!(unicast.session_url().unwrap(), "udp://127.0.0.1:5000");
        let group =
            |group: &str| UdpOptions::new().with_join(MulticastJoin::new(group.parse().unwrap()));
        let multicast =
            TsUdpRoute::new("a", "0.0.0.0:5000").with_socket_options(group("239.1.1.1"));
        assert_eq!(multicast.session_url().unwrap(), "udp://239.1.1.1:5000");
        let v6 = TsUdpRoute::new("a", "[::]:5000").with_socket_options(group("ff02::1"));
        assert_eq!(v6.session_url().unwrap(), "udp://[ff02::1]:5000");
    }

    #[test]
    fn the_session_config_carries_the_socket_options() {
        let options = UdpOptions::new()
            .with_recv_buffer_bytes(std::num::NonZeroU32::new(1 << 20).unwrap())
            .with_reuse_address(true)
            .with_join(
                MulticastJoin::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
                    .with_interface(MulticastInterface::V4(Ipv4Addr::new(192, 168, 1, 10))),
            );
        // The route's group is the bind's group: the session URL and the join agree.
        let route = TsUdpRoute::new("a", "0.0.0.0:5000").with_socket_options(
            options.clone().with_join(
                MulticastJoin::new("239.1.1.1".parse().unwrap())
                    .with_interface(MulticastInterface::V4(Ipv4Addr::new(192, 168, 1, 10))),
            ),
        );
        let config = route.session_config().unwrap();
        assert_eq!(
            config.udp.options.recv_buffer_bytes,
            std::num::NonZeroU32::new(1 << 20)
        );
        assert!(config.udp.options.reuse_address);
        assert_eq!(
            config.udp.options.join,
            Some(
                MulticastJoin::new(IpAddr::V4(Ipv4Addr::new(239, 1, 1, 1)))
                    .with_interface(MulticastInterface::V4(Ipv4Addr::new(192, 168, 1, 10)))
            )
        );
        let indexed = UdpOptions::new().with_join(
            MulticastJoin::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
                .with_interface(MulticastInterface::V6Index(3)),
        );
        let route = TsUdpRoute::new("a", "[::]:5000").with_socket_options(
            indexed.with_join(
                MulticastJoin::new("ff02::1".parse().unwrap())
                    .with_interface(MulticastInterface::V6Index(3)),
            ),
        );
        assert_eq!(
            route.session_config().unwrap().udp.options.join,
            Some(
                MulticastJoin::new(IpAddr::V6("ff02::1".parse().unwrap()))
                    .with_interface(MulticastInterface::V6Index(3))
            )
        );
    }
}
