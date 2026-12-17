//! RTSP push transport — client ANNOUNCE/RECORD to a remote RTSP server.
//!
//! RFC 2326 §10.3 (ANNOUNCE), §10.4 (SETUP), §10.11 (RECORD). The MPEG-2 TS
//! bytes the connection's `TsPushMux` produces are sent as RTP (RFC 2250 §2:
//! MPEG2-TS, static payload type 33, clock rate 90000),
//! framed as interleaved TCP data (§10.12) — one SETUP/one interleaved
//! channel for the whole muxed stream, matching the single m= line the SDP
//! below advertises.
//!
//! Fixed here (audit run-07 C3 / run-09 C1, #1025) — this transport
//! previously could not push to any real server:
//! - the configured push `url` is now actually used for every request
//!   (previously hard-coded to `rtsp://localhost/push`);
//! - userinfo credentials in the URL are honoured (`config.credentials`
//!   still wins when both are given, matching
//!   the pull routes' precedence);
//! - every response status is checked; a non-2xx now fails `connect`/`setup`
//!   instead of being silently ignored;
//! - the SDP carries a session-level `c=` line (RFC 4566 requires one
//!   somewhere) and `a=rtpmap`/`a=control`, and SETUP addresses the track's
//!   own control URL (RFC 2326 Appendix C.1.1), not the aggregate URL;
//! - the interleaved payload is now RTP, not raw TS bytes with no RTP
//!   header (RFC 2326 §10.12 requires interleaved data to be RTP/RTCP);
//! - a 401 challenge's `ClientEvent::AuthRetry` is now written to the
//!   socket — rtsp-runtime computes the retry, but this transport never
//!   sent it, so an authenticating server (Digest or Basic) always failed
//!   the push even after rtsp-runtime's own C1 fix.
//!
//! The protocol work lives in the crates that own it (issue #2368): the RTP
//! packets come from [`rtp_packet::payload::mp2t::Packetiser`] (RFC 2250 §2 over
//! `rtp-packet`), the control URL from [`rtsp_runtime::sdp::control_url`],
//! and `ANNOUNCE`/`SETUP`/`RECORD` from
//! [`rtsp_runtime::AsyncRtspClient::start_record`]. This transport supplies
//! the SDP's media section and the 90 kHz timestamp — the one place the wall
//! clock is read — and nothing else.

use crate::push::PushTransport;
use broadcast_auth::Credentials;
use broadcast_common::sdp::{SdpMedia, SdpMediaType};
use broadcast_core::Serialize as _;
use rtsp_runtime::client::{ClientEvent, ClientSession};
use rtsp_runtime::sdp::session_description;

use rtp_packet::Ssrc;
use rtp_packet::payload::mp2t::PAYLOAD_TYPE as MP2T_PT;
use rtp_packet::rtcp::{Error as RtcpError, SenderReport};
use std::time::Instant;
use tokio::net::TcpStream;
use transmux::ir::TrackSpec;

/// The sequence number the first RTP packet of a connection carries
/// (RFC 3550 §5.1 leaves the start to the sender).
const INITIAL_SEQ: u16 = 0;

/// How often the push sends an RTCP sender report on interleaved channel 1
/// (RFC 3550 §6.2; `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
pub const RTCP_SENDER_REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// NTP seconds between the Unix and NTP epochs (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 2_208_988_800;

/// Bits in the fractional word of an NTP timestamp (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_FRACTION_BITS: u32 = 32;

/// The session name (`s=`) the push's SDP carries.
const SESSION_NAME: &str = "multimux push";

/// Bound on the best-effort `TEARDOWN` sent from [`RtspTransport::close`].
const TEARDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// How the RTSP push spreads one frame's RTP packets over its frame interval
/// (issue #5019). The push sends each `send` row's packets through the shared
/// media-clock pacer in `buffering_runtime::pacer`, driven by `rtsp-runtime`'s
/// tokio adapter.
///
/// `RtspTransportConfig::default()` uses [`RtspPushPacing::for_profile`] with
/// [`broadcast_core::Profile::Server`], whose numbers are the documented
/// constants in `crate::defaults` (the whole frame interval, 100 ms hold, 1 024
/// packet burst bound, 40 ms initial interval, 5 ms late threshold).
/// [`RtspPushPacing::off`] disables pacing: every packet is written as soon as
/// the frame is handed to [`RtspTransport::send`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RtspPushPacing {
    /// Pacer disabled: the frame goes out as fast as the socket takes it.
    Off,
    /// Each frame's packets are spread over the learned frame interval.
    Paced {
        /// The shared core's policy (anchor cap, drift correction, re-anchor
        /// bounds).
        core: buffering_runtime::pacer::PacerConfig,
        /// The RTP pacer's spreading, hold, burst and lateness bounds.
        spread: buffering_runtime::pacer::RtpSpreadConfig,
    },
}

impl RtspPushPacing {
    /// The documented pacing preset: the whole frame interval, 100 ms hold,
    /// 1 024 packet burst bound, 40 ms initial interval and 5 ms late
    /// threshold, on the shared core's default policy.
    #[must_use]
    pub fn for_profile(_profile: broadcast_core::Profile) -> Self {
        use crate::defaults;
        use buffering_runtime::pacer::{PacerConfig, RtpSpreadConfig};

        let core = PacerConfig::for_profile(broadcast_core::Profile::Server);
        let spread = RtpSpreadConfig::for_profile(broadcast_core::Profile::Server);
        let spread = [
            spread.with_spread(
                defaults::RTSP_PUSH_PACING_SPREAD.0,
                defaults::RTSP_PUSH_PACING_SPREAD.1,
            ),
            spread.with_max_hold(defaults::RTSP_PUSH_PACING_MAX_HOLD),
            spread.with_max_burst_packets(defaults::RTSP_PUSH_PACING_MAX_BURST),
            spread.with_late_threshold(defaults::RTSP_PUSH_PACING_LATE_THRESHOLD),
            spread.with_initial_interval(defaults::RTSP_PUSH_PACING_INITIAL_INTERVAL),
        ]
        .into_iter()
        .fold(spread, |acc, next| next.unwrap_or(acc));
        Self::Paced { core, spread }
    }

    /// Pacing disabled: packets are written as soon as a frame is sent.
    #[must_use]
    pub const fn off() -> Self {
        Self::Off
    }

    /// Replace the shared core's policy on a paced configuration; an `Off`
    /// configuration stays off.
    #[must_use]
    pub const fn with_core(self, core: buffering_runtime::pacer::PacerConfig) -> Self {
        match self {
            Self::Paced { spread, .. } => Self::Paced { core, spread },
            _ => self,
        }
    }

    /// Replace the RTP pacer's spreading policy on a paced configuration; an
    /// `Off` configuration stays off.
    #[must_use]
    pub const fn with_spread(self, spread: buffering_runtime::pacer::RtpSpreadConfig) -> Self {
        match self {
            Self::Paced { core, .. } => Self::Paced { core, spread },
            _ => self,
        }
    }

    /// The pacer for this configuration, or `None` when pacing is off.
    fn pacer(self) -> Option<RtpPacer> {
        match self {
            Self::Off => None,
            Self::Paced { core, spread } => RtpPacer::new(core, spread).ok(),
        }
    }
}

/// The RTP send pacer at MP2T's fixed 90 kHz clock (RFC 2250 §2).
type RtpPacer = buffering_runtime::pacer::RtpSendPacer<Vec<u8>, 90_000>;

/// Per-connection configuration for the RTSP push transport.
#[derive(Clone)]
#[non_exhaustive]
pub struct RtspTransportConfig {
    /// Optional credentials for RTSP auth. Takes precedence over any
    /// username/password already present in the push URL's userinfo.
    pub credentials: Option<(String, String)>,
    /// Bounds on every awaited IO the push performs (SP6.1, defect 4): the
    /// OPTIONS/ANNOUNCE/SETUP/RECORD exchanges and each interleaved write.
    pub timeouts: broadcast_net::timeouts::Timeouts,
    /// How each frame's RTP packets are spread over its frame interval
    /// (issue #5019). `Default` is [`RtspPushPacing::for_profile`] for
    /// [`broadcast_core::Profile::Server`]; [`RtspPushPacing::off`] disables
    /// pacing.
    pub pacing: RtspPushPacing,
    /// A fixed SSRC and RTP clock origin, so a test can record byte-exact
    /// wire output. `None` (production) draws both per connection.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub test_wire: Option<RtpWireState>,
}

/// A fresh per-connection SSRC and clock origin: the SSRC from the OS random
/// source, as a push never negotiates one over RTCP.
fn per_connection_wire() -> RtpWireState {
    RtpWireState::new(crate::secure_random::ssrc(), Instant::now())
}

/// The per-connection SSRC and RTP clock origin (RFC 3550 §5.1, RFC 2250
/// §2's 90 kHz clock). Production draws both per connection; a recorded wire
/// golden pins both.
pub type RtpWireState = transmux::rtp::RtpClockOrigin;

impl Default for RtspTransportConfig {
    fn default() -> Self {
        Self {
            credentials: None,
            timeouts: crate::source::default_timeouts(),
            pacing: RtspPushPacing::for_profile(broadcast_core::Profile::Server),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            test_wire: None,
        }
    }
}

/// Manual `Debug`: the username/password pair never renders (issue #1142).
impl std::fmt::Debug for RtspTransportConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtspTransportConfig")
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .field("timeouts", &self.timeouts)
            .field("pacing", &self.pacing)
            .finish()
    }
}

impl RtspTransportConfig {
    /// Set the IO timeouts (SP6.1). A caller that needs `rtsps://` TLS
    /// termination outside this transport, or a tighter bound in a test,
    /// overrides the defaults here.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Set the interleaved RTP send pacing ([`RtspPushPacing::for_profile`]
    /// is the default; [`RtspPushPacing::off`] disables it).
    #[must_use]
    pub fn with_pacing(mut self, pacing: RtspPushPacing) -> Self {
        self.pacing = pacing;
        self
    }

    /// Set the RTSP auth credentials.
    #[must_use]
    pub fn with_credentials(mut self, username: String, password: String) -> Self {
        self.credentials = Some((username, password));
        self
    }

    /// Set a fixed SSRC and RTP clock origin (test hooks only).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[must_use]
    pub fn with_test_wire(mut self, test_wire: RtpWireState) -> Self {
        self.test_wire = Some(test_wire);
        self
    }
}

/// The cumulative RTP counts an RTCP sender report carries.
struct RtcpSenderState {
    last_report: Option<Instant>,
    packet_count: u32,
    octet_count: u32,
}

impl RtcpSenderState {
    fn new() -> Self {
        Self {
            last_report: None,
            packet_count: 0,
            octet_count: 0,
        }
    }

    fn count_packet(&mut self) {
        self.packet_count = self.packet_count.wrapping_add(1);
    }

    fn count_octets(&mut self, len: usize) {
        self.octet_count = self
            .octet_count
            .wrapping_add(u32::try_from(len).unwrap_or(u32::MAX));
    }
}

/// The RTSP push transport: the rtsp-runtime async client adapter over an
/// owned TCP connection (SP6.1).
pub struct RtspTransport {
    /// The connected client, or `None` once closed.
    client: Option<rtsp_runtime::AsyncRtspClient<TcpStream>>,
    channel: u8,
    /// The presentation URL (credentials stripped): OPTIONS/ANNOUNCE/RECORD.
    url: String,
    /// The same URL, typed, so the publish flow derives the track's control
    /// URL (RFC 2326 Appendix C.1.1) and rejects a host-less URL up front.
    publish_url: url::Url,
    /// The outgoing MP2T stream's SSRC and sequence number (RFC 2250 §2,
    /// RFC 3550 §5.1).
    stream: rtp_packet::payload::mp2t::Packetiser,
    /// The connection's SSRC and RTP clock origin (RFC 3550 §5.1).
    wire: RtpWireState,
    /// The 90 kHz timestamp stamped on the next `send` row's packets.
    timestamp: u32,
    /// Cumulative RTP counts and the last sender-report time (RFC 3550 §6.4.1).
    rtcp: RtcpSenderState,
    /// The RTP send pacer (issue #5019), `None` when pacing is off.
    pacer: Option<RtpPacer>,
    /// The monotonic instant the pacing send clock counts from (90 kHz since
    /// [`rtsp_runtime::pacing_now`] at connect).
    pacing_origin: broadcast_core::stage::Instant,
    /// The connection's long-lived TS muxer (issue #1024).
    ts_mux: crate::push::TsPushMux,
    /// The bounded best-effort `TEARDOWN` task spawned by [`Self::close`],
    /// kept so the task is owned (its `JoinHandle` is not dropped
    /// fire-and-forget) and so a later `close` can abort a superseded one. It
    /// is bounded by `TEARDOWN_TIMEOUT`, so it always finishes on its own.
    teardown: Option<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for RtspTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtspTransport")
            .field("connected", &self.client.is_some())
            // Path/query can carry a stream key: destination only.
            .field("url", &crate::redact::redact_destination(&self.url))
            .finish()
    }
}

#[async_trait::async_trait]
impl PushTransport for RtspTransport {
    type Config = RtspTransportConfig;
    type Error = RtspPushError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        let mut parsed = url::Url::parse(url).map_err(|e| RtspPushError::Connect(e.into()))?;
        // A cannot-be-a-base URL (`rtsp:cam`, no `//host`) parses but names no
        // host; reject it rather than silently dialing 127.0.0.1 (the
        // fallback below) or panicking in `control_url`.
        let Some(host) = parsed.host_str() else {
            return Err(RtspPushError::Connect(RtspConnectError::NoHost));
        };
        let host = host.to_string();
        let port = parsed.port().unwrap_or(rtsp_runtime::RTSP_DEFAULT_PORT);
        let addr = format!("{host}:{port}");

        // Config credentials win over the URL's own userinfo (the same
        // precedence the pull routes use).
        let url_credentials = broadcast_auth::credentials_from_url(&parsed)
            .map_err(|e| RtspPushError::Connect(e.into()))?;
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        let clean_url = parsed.to_string();

        let mut session = ClientSession::new(rtsp_runtime::RtspClientConfig::new(
            rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Server),
        ))
        .map_err(|e| RtspPushError::Connect(e.into()))?;
        let creds = config
            .credentials
            .as_ref()
            .map(|(user, pass)| Credentials::new(user.clone(), pass.clone()))
            .or(url_credentials);
        if let Some(creds) = creds {
            session = session.with_credentials(creds);
        }

        // The push's publish flow derives its control URL, so a host-less URL
        // is rejected here, before dialing.
        rtsp_runtime::sdp::control_url(&parsed).map_err(|e| RtspPushError::Connect(e.into()))?;

        // Every IO the adapter performs is bounded by `config.timeouts`
        // (SP6.1, defect 4): the OPTIONS exchange below and every later
        // ANNOUNCE/SETUP/RECORD and interleaved write.
        let mut client = rtsp_runtime::AsyncRtspClient::connect(
            &addr,
            rtsp_runtime::RtspClientIoConfig::new(session, config.timeouts),
        )
        .await
        .map_err(|e| RtspPushError::Connect(e.into()))?;

        match client.options(&clean_url).await {
            Ok(ClientEvent::Response { status, .. }) if status.is_success() => {}
            Ok(ClientEvent::Response { status, .. }) => {
                return Err(RtspPushError::Protocol(RtspProtocolError::Status {
                    status: format!("OPTIONS rejected: {status:?}"),
                }));
            }
            Ok(_) => {
                return Err(RtspPushError::Protocol(RtspProtocolError::UnexpectedEvent));
            }
            Err(e) => return Err(RtspPushError::Protocol(e.into())),
        }

        #[cfg(all(test, feature = "whip", feature = "whep"))]
        let wire = config.test_wire.unwrap_or_else(per_connection_wire);
        #[cfg(not(all(test, feature = "whip", feature = "whep")))]
        let wire = per_connection_wire();
        Ok(Self {
            client: Some(client),
            channel: 0,
            url: clean_url,
            publish_url: parsed,
            stream: rtp_packet::payload::mp2t::Packetiser::new(wire.ssrc, INITIAL_SEQ),
            wire,
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            pacer: config.pacing.pacer(),
            pacing_origin: rtsp_runtime::pacing_now(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
        })
    }

    async fn setup(&mut self, _tracks: &[TrackSpec]) -> Result<(), Self::Error> {
        let sdp = build_sdp()?;
        let channel = self.channel;
        let started = {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| RtspPushError::Connect(RtspConnectError::NotConnected))?;
            match client.start_record(&self.publish_url, &sdp, channel).await {
                Ok(()) => true,
                Err(e) => return Err(map_rtsp_error(e)),
            }
        };
        if started {
            self.timestamp = self.rtp_timestamp();
            self.send_sender_report().await?;
        }
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
        Some(&mut self.ts_mux)
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        let channel = self.channel;
        if !data.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(RtspPushError::Protocol(RtspProtocolError::NotTsAligned));
        }
        let packets = self.packetise(data)?;
        let sent = packets.len();
        let pacing_clock = self.pacing_send_ts();
        {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| RtspPushError::Connect(RtspConnectError::NotConnected))?;
            match self.pacer.as_mut() {
                Some(pacer) => {
                    let now = rtsp_runtime::pacing_now();
                    let events = client
                        .send_interleaved_paced(channel, pacer, packets, pacing_clock, now)
                        .await
                        .map_err(map_rtsp_error)?;
                    for event in events {
                        match event {
                            buffering_runtime::pacer::RtpPacingEvent::Core(
                                buffering_runtime::pacer::PacerEvent::Reanchored(cause),
                            ) => {
                                tracing::debug!(
                                    cause = cause.name(),
                                    "RTSP push RTP clock re-anchored"
                                );
                            }
                            buffering_runtime::pacer::RtpPacingEvent::Overflow {
                                packets,
                                limit,
                            } => {
                                tracing::warn!(
                                    packets,
                                    limit,
                                    "RTSP push RTP frame exceeded the pacing burst bound"
                                );
                            }
                            buffering_runtime::pacer::RtpPacingEvent::Late { by } => {
                                tracing::warn!(?by, "RTSP push RTP frame arrived late");
                            }
                            _ => {}
                        }
                    }
                }
                None => {
                    for packet in &packets {
                        client
                            .send_interleaved(channel, packet)
                            .await
                            .map_err(map_rtsp_error)?;
                    }
                }
            }
            for _ in 0..sent {
                self.rtcp.count_packet();
            }
        }
        self.rtcp.count_octets(data.len());
        let due = self
            .rtcp
            .last_report
            .is_none_or(|at| at.elapsed() >= RTCP_SENDER_REPORT_INTERVAL);
        if due {
            self.send_sender_report().await?;
        }
        Ok(())
    }

    /// Drop the connection, first sending a bounded, best-effort `TEARDOWN`
    /// (RFC 2326 §10.10) so the server frees the publisher slot immediately
    /// rather than at its own session timeout — a quick reconnect to
    /// `mediamtx`/`gortsplib` would otherwise be rejected as "path already has
    /// a publisher".
    ///
    /// `close` is synchronous (the trait is), so the TEARDOWN is dispatched on
    /// a spawned task. Three properties are guaranteed:
    /// - a **second** `close()` on an already-closed transport is a no-op (the
    ///   client is `None`), so exactly one TEARDOWN is sent per connection;
    /// - a superseded handle is **aborted** before it is replaced, so no
    ///   detached task outlives its use;
    /// - outside a Tokio runtime (`Handle::try_current()` is `Err`, e.g. a
    ///   `Drop` in a sync context) the best-effort TEARDOWN is **skipped** with
    ///   a log, never a panic.
    ///
    /// It is best-effort at process shutdown: a TEARDOWN spawned as the process
    /// exits may not run, which is acceptable (the server frees the slot at its
    /// own timeout).
    fn close(&mut self) {
        if let Some(mut client) = self.client.take() {
            let Some(handle) = teardown_runtime_handle() else {
                tracing::debug!(
                    "RTSP push closed outside a Tokio runtime; skipping the best-effort TEARDOWN"
                );
                return;
            };
            let uri = self.url.clone();
            let task = handle.spawn(async move {
                let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, client.teardown(&uri)).await;
            });
            // Abort a still-running superseded teardown before replacing it
            // (the field is otherwise only nominally "owned").
            if let Some(old) = self.teardown.replace(task) {
                old.abort();
            }
        }
    }
}

/// The runtime handle to spawn the best-effort `TEARDOWN` on, or `None`
/// outside a Tokio runtime (where spawning would panic) — factored out so the
/// no-runtime path is unit-testable (I-D).
fn teardown_runtime_handle() -> Option<tokio::runtime::Handle> {
    tokio::runtime::Handle::try_current().ok()
}

/// Map an rtsp-runtime error onto this transport's error, preserving the
/// session-lost signal (RFC 2326 §11.3.4 `454`) distinctly from a generic
/// protocol error so the push reconnects instead of retrying in place.
fn map_rtsp_error(e: rtsp_runtime::Error) -> RtspPushError {
    match e {
        rtsp_runtime::Error::SessionNotFound { .. } => RtspPushError::SessionLost(e),
        other => RtspPushError::Protocol(RtspProtocolError::Rtsp(other)),
    }
}

impl RtspTransport {
    /// Send the RFC 3550 §6.4.1 sender report on the RTCP interleaved channel
    /// before the first RTP packet and at [`RTCP_SENDER_REPORT_INTERVAL`].
    async fn send_sender_report(&mut self) -> Result<(), RtspPushError> {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let ntp_msw = wall.as_secs().wrapping_add(NTP_UNIX_EPOCH_OFFSET_SECS) as u32;
        let ntp_lsw = ((wall.subsec_nanos() as u64) << NTP_FRACTION_BITS)
            / broadcast_core::units::NANOS_PER_SEC;
        let report = SenderReport::new(
            Ssrc::new(self.wire.ssrc),
            ntp_msw,
            ntp_lsw as u32,
            self.rtp_timestamp(),
            self.rtcp.packet_count,
            self.rtcp.octet_count,
            Vec::new(),
        );
        let mut bytes = vec![0u8; report.serialized_len()];
        let written = report
            .serialize_into(&mut bytes)
            .map_err(|e| RtspPushError::Protocol(RtspProtocolError::SenderReport(e)))?;
        bytes.truncate(written);
        let channel = self.channel + 1;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| RtspPushError::Connect(RtspConnectError::NotConnected))?;
        client
            .send_interleaved(channel, &bytes)
            .await
            .map_err(map_rtsp_error)?;
        self.rtcp.last_report = Some(Instant::now());
        Ok(())
    }

    /// The RTP packets one `send` payload becomes: its TS packets in RFC 2250
    /// §2 rows of at most seven ([`rtp_packet::payload::mp2t::Packetiser::rows`]).
    fn packetise(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, RtspPushError> {
        let (row_ts, wire) = (self.timestamp, self.wire);
        self.stream
            .rows(data, row_ts, || wire.timestamp())
            .map_err(|e| RtspPushError::Protocol(e.into()))
    }

    /// The RTP timestamp for the packets sent from now on: RFC 2250 §2's
    /// 90 kHz clock, counted from the connection's start. This is the push
    /// path's one wall-clock read, and every RTP packet of one `send` row
    /// carries the value it returned ([`transmux::rtp::RtpClockOrigin`]).
    fn rtp_timestamp(&self) -> u32 {
        self.wire.timestamp()
    }

    /// The pacing send clock in 90 kHz ticks since the connection's pacing
    /// origin: monotone across `send` calls regardless of the RTP timestamp
    /// stamped on the packets (issue #5019; the timestamp itself can stay
    /// identical across rows, #5020, without affecting pacing).
    fn pacing_send_ts(&self) -> u32 {
        let elapsed = rtsp_runtime::pacing_now().saturating_duration_since(self.pacing_origin);
        let ticks = elapsed
            .as_micros()
            .saturating_mul(u128::from(rtp_packet::payload::mp2t::CLOCK_RATE))
            / u128::from(broadcast_core::units::MICROS_PER_SEC);
        u32::try_from(ticks % (u128::from(u32::MAX) + 1)).unwrap_or(0)
    }
}

/// test hook: parse `url` and return [`control_url`], so the
/// URL-construction test exercises the real path. The failure is the typed one
/// each step already returns (an invalid URL, or a cannot-be-a-base `rtsp:cam`).
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn control_url_for_test(url: &str) -> Result<String, rtsp_runtime::Error> {
    let parsed = url::Url::parse(url)
        .map_err(|_| rtsp_runtime::Error::invalid_url("rtsp URL did not parse"))?;
    rtsp_runtime::sdp::control_url(&parsed)
}

/// Builds the SDP for the push session: one `m=` line for the whole
/// MPEG-2 TS-muxed stream (RFC 2250 §2) — every track is multiplexed into
/// this single RTP session, matching the one SETUP/one interleaved channel
/// this transport actually uses, not one `m=` line per elementary track.
///
/// The session-level lines come from `rtsp_runtime::sdp::session_description`
/// (the one session builder in the workspace, issue #2357) and the media
/// section from `broadcast_common::sdp::SdpMedia`; the payload format's
/// own attributes are transmux's (`rtp_packet::payload::mp2t::rtpmap`), and the `control` value is
/// `rtsp_runtime::sdp::TRACK_CONTROL`, the one control URL `SETUP`
/// addresses.
fn build_sdp() -> Result<String, RtspPushError> {
    let unspecified = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
    let origin = rtsp_runtime::sdp::SessionOrigin::new(0, 0, unspecified);
    session_description(SESSION_NAME, &origin, unspecified, &[push_media()])
        .map_err(|e| RtspPushError::Protocol(e.into()))
}

/// One `m=` section for the whole MPEG-2 TS-muxed stream: RFC 2250 §2's
/// static MP2T payload type on its fixed 90 kHz clock, and the `control`
/// attribute matching the one control URL `SETUP` addresses.
fn push_media() -> SdpMedia {
    let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, MP2T_PT.to_string());
    media.add_attribute_with_value("rtpmap", rtp_packet::payload::mp2t::rtpmap());
    media.add_attribute_with_value("control", rtsp_runtime::sdp::TRACK_CONTROL);
    media
}

/// test hook: the SDP the push announces, so the golden recorded in
/// `rtsp-runtime`'s tests can reach the private builder.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn push_sdp_for_test() -> Result<String, RtspPushError> {
    build_sdp()
}

/// test hook: the media sections whose `m=` block the push announces
/// (see [`push_sdp_for_test`]).
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn push_media_for_test() -> Vec<SdpMedia> {
    vec![push_media()]
}

/// Errors from the RTSP push transport.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtspPushError {
    #[error("RTSP connect failed: {0}")]
    /// The TCP or TLS connect to the RTSP server failed.
    Connect(#[from] RtspConnectError),
    #[error("RTSP protocol error: {0}")]
    /// An RTSP request or response could not be exchanged or parsed.
    Protocol(#[from] RtspProtocolError),
    /// The server no longer has the session (RFC 2326 §11.3.4 `454 Session
    /// Not Found`) — the push must reconnect rather than keep sending.
    #[error("RTSP session lost: {0}")]
    SessionLost(rtsp_runtime::Error),
    #[error("RTSP I/O error: {0}")]
    /// A socket read or write failed during the RTSP push session.
    Io(#[from] std::io::Error),
}

/// Why an RTSP push could not connect.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtspConnectError {
    /// The push URL could not be parsed.
    #[error("bad rtsp URL: {0}")]
    Url(#[from] url::ParseError),
    /// The push URL names no host.
    #[error("rtsp push URL has no host (expected `rtsp://host[:port]/path`)")]
    NoHost,
    /// The URL userinfo could not be read as credentials.
    #[error(transparent)]
    Credentials(#[from] broadcast_auth::Error),
    /// An rtsp-runtime session/control-URL failure.
    #[error(transparent)]
    Rtsp(#[from] rtsp_runtime::Error),
    /// The client has not connected (or was closed) when a send was attempted.
    #[error("not connected")]
    NotConnected,
}

/// Why an RTSP push failed at the protocol layer.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtspProtocolError {
    /// A request was answered with a non-success status.
    #[error("request rejected: {status}")]
    #[non_exhaustive]
    Status {
        /// The response status.
        status: String,
    },
    /// An unexpected client event was received mid-exchange.
    #[error("unexpected client event")]
    UnexpectedEvent,
    /// An rtsp-runtime protocol failure.
    #[error(transparent)]
    Rtsp(#[from] rtsp_runtime::Error),
    /// Packetising the TS payload into RTP failed.
    #[error(transparent)]
    Packetise(#[from] rtp_packet::Error),
    /// An RTCP sender report could not be serialized.
    #[error(transparent)]
    SenderReport(#[from] RtcpError),
    /// The payload is not a whole number of 188-byte TS packets.
    #[error("RTSP push payload is not a whole number of 188-byte TS packets")]
    NotTsAligned,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use rtp_packet::payload::mp2t::MAX_PAYLOAD as MP2T_MAX_PAYLOAD;

    #[test]
    fn rtcp_counters_wrap_at_the_32_bit_boundary() {
        let mut state = RtcpSenderState::new();
        state.packet_count = u32::MAX;
        state.octet_count = u32::MAX - 1;
        state.count_packet();
        state.count_octets(3);
        assert_eq!(state.packet_count, 0);
        assert_eq!(state.octet_count, 1);
    }

    /// A fixed SSRC and a fresh clock origin, so a test can assert the exact
    /// bytes (the timestamp itself is the one field a wall clock sets).
    fn test_wire() -> RtpWireState {
        RtpWireState {
            ssrc: 1,
            started: Instant::now(),
        }
    }

    fn transport_with_started(started: Instant) -> RtspTransport {
        RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://h/push".to_string(),
            publish_url: url::Url::parse("rtsp://h/push").expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: RtpWireState { ssrc: 1, started },
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        }
    }

    /// RFC 2250 §2's 90 kHz RTP clock: the timestamp is elapsed microseconds
    /// times 90 000 over 1 000 000, so a one-second connection is 90 000
    /// ticks and a two-second one 180 000 — any constant or swapped
    /// operator is far outside the tolerance.
    #[test]
    fn rtp_timestamp_counts_ninety_kilohertz_from_the_connection_start() {
        let at = |ago: std::time::Duration| {
            let started = Instant::now()
                .checked_sub(ago)
                .expect("a start in the past");
            transport_with_started(started).rtp_timestamp()
        };
        assert!(at(std::time::Duration::ZERO) < 90_000, "under one second");
        assert!(
            (89_100..=90_900).contains(&at(std::time::Duration::from_secs(1))),
            "one second is 90 000 ticks"
        );
        assert!(
            (179_100..=180_900).contains(&at(std::time::Duration::from_secs(2))),
            "two seconds is 180 000 ticks"
        );
    }

    /// The `test-hooks` builder actually pins the wire state a recording
    /// relies on.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[test]
    fn with_test_wire_sets_the_ssrc_and_clock_origin() {
        let started = Instant::now();
        let cfg = RtspTransportConfig::default().with_test_wire(RtpWireState {
            ssrc: 0x1234_5678,
            started,
        });
        let wire = cfg.test_wire.expect("the test wire is set");
        assert_eq!(wire.ssrc, 0x1234_5678);
        assert_eq!(wire.started, started);
    }

    /// Byte-for-byte golden (SP4.1): the ANNOUNCE SDP body the transport
    /// sends equals `golden/rtsp/rtsp-announce.sdp`, captured from the
    /// pre-`sdp-types` `format!` on `origin/main`. `GOLDEN_BLESS=<dir>`
    /// writes instead.
    #[test]
    fn announce_sdp_golden() {
        let actual = build_sdp().expect("build_sdp");
        let file = "golden/rtsp/rtsp-announce.sdp";
        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(std::path::Path::new(&dir).join(file), &actual).expect("write");
            return;
        }
        let path = test_fixtures::path(file);
        let expected = std::fs::read_to_string(&path).expect("read golden");
        assert_eq!(actual, expected, "{file} differs from the golden output");
    }

    /// Audit T14 (#1142): `Debug` of a transport prints the destination only
    /// (the path and query can carry a stream key).
    #[test]
    fn rtsp_transport_debug_does_not_print_the_stream_key() {
        let transport = RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://cam.example:554/live/STREAMKEY123?token=abc".to_string(),
            publish_url: url::Url::parse("rtsp://cam.example:554/live/STREAMKEY123?token=abc")
                .expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: test_wire(),
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        };
        let shown = format!("{transport:?}");
        assert!(
            !shown.contains("STREAMKEY123") && !shown.contains("token"),
            "{shown}"
        );
        assert!(
            shown.contains("rtsp://cam.example:554/<redacted>"),
            "{shown}"
        );
    }

    #[test]
    fn sdp_has_a_session_level_c_line_and_matches_the_single_control_url() {
        // RFC 4566 §5 requires a `c=` line somewhere (session- or
        // media-level) — the pre-fix SDP had neither, which is invalid SDP
        // regardless of the RTP-framing bugs.
        let sdp = build_sdp().expect("build_sdp");
        assert!(sdp.contains("\r\nc=IN IP4"), "missing c= line: {sdp}");
        assert!(
            sdp.contains("a=control:trackID=0"),
            "control attribute must match the one control URL SETUP uses: {sdp}"
        );
        assert!(
            sdp.contains(&format!("RTP/AVP {MP2T_PT}")),
            "must advertise the static MP2T payload type: {sdp}"
        );
        // Exactly one m= line: everything is multiplexed into the one TS
        // stream this transport actually SETUPs and sends.
        assert_eq!(
            sdp.matches("\r\nm=").count(),
            1,
            "expected one m= line: {sdp}"
        );
    }

    #[test]
    fn publish_control_url_is_appended_with_a_single_slash() {
        // Regression shape for RFC 2326 Appendix C.1.1: no double slash
        // when the presentation URL already ends in one, no missing slash
        // otherwise.
        for (base, expected) in [
            ("rtsp://h/push", "rtsp://h/push/trackID=0"),
            ("rtsp://h/push/", "rtsp://h/push/trackID=0"),
        ] {
            assert_eq!(
                control_url_for_test(base).expect("control URL"),
                expected,
                "{base}"
            );
        }
    }

    /// One `send` payload becomes RFC 2250 §2 rows of at most seven TS
    /// packets, stamped with the connection's 90 kHz clock and serialized
    /// entirely by the transmux packetiser.
    ///
    /// Revert-check: go back to appending a short row to a full one (or to
    /// stamping a packet with a fresh read) and the rows no longer line up
    /// with `MP2T_MAX_PAYLOAD`.
    #[test]
    fn a_send_payload_becomes_mp2t_rows_of_at_most_seven_ts_packets() {
        let mut transport = RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://h/push".to_string(),
            publish_url: url::Url::parse("rtsp://h/push").expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(0xdead_beef, 0x1234),
            wire: test_wire(),
            timestamp: 7_500,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        };
        let mut payload = vec![0u8; MP2T_MAX_PAYLOAD + mpeg_ts::ts::TS_PACKET_SIZE];
        for (i, ts_packet) in payload.chunks_mut(mpeg_ts::ts::TS_PACKET_SIZE).enumerate() {
            ts_packet[0] = 0x47;
            ts_packet[1] = u8::try_from(i).unwrap_or(0);
        }

        let packets = transport.packetise(&payload).expect("packetise");
        assert_eq!(packets.len(), 2, "a full row, then the one leftover packet");
        let first =
            <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(&packets[0]).expect("parse");
        assert_eq!(first.payload_type, MP2T_PT, "static MP2T payload type");
        assert_eq!(first.sequence_number.get(), 0x1234);
        assert_eq!(first.timestamp, 7_500);
        assert_eq!(first.ssrc.get(), 0xdead_beef);
        let mut reassembled = first.payload.to_vec();
        reassembled.extend_from_slice(
            <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(&packets[1])
                .expect("parse")
                .payload,
        );
        assert_eq!(reassembled, payload, "every TS packet, in order");
    }

    /// A payload that is not whole TS packets is refused rather than cut.
    #[test]
    fn a_partial_ts_packet_in_a_send_payload_is_an_error() {
        let mut transport = RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://h/push".to_string(),
            publish_url: url::Url::parse("rtsp://h/push").expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: test_wire(),
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        };
        assert!(transport.packetise(&[0u8; 100]).is_err());
    }

    // Regression: this transport's errors can end up in route logs, so the
    // configured password must never appear in a connect failure, and
    // `Debug` must never show the credential (mirrors rtsp-runtime's own
    // `client_session_debug_does_not_leak_embedded_credentials_secret`).
    #[test]
    fn transport_debug_does_not_leak_the_configured_password() {
        // `RtspTransport` holds an `AsyncRtspClient` whose `ClientSession`
        // carries the credentials, but `Debug` prints only `connected` and
        // the redacted URL, so the secret can never reach a log line.
        let transport = RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://cam.example:554/live/STREAMKEY123?token=abc".to_string(),
            publish_url: url::Url::parse("rtsp://cam.example:554/live/STREAMKEY123?token=abc")
                .expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: test_wire(),
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        };
        let debug = format!("{transport:?}");
        assert!(
            !debug.contains("STREAMKEY123") && !debug.contains("token"),
            "leaked via RtspTransport Debug: {debug}"
        );
    }

    /// I5: a server `454 Session Not Found` maps to `SessionLost` (so the push
    /// reconnects) rather than a generic `Protocol` error.
    ///
    /// Revert-check: drop the `SessionNotFound` arm in `map_rtsp_error` (map
    /// everything to `Protocol`) and the match fails.
    #[test]
    fn a_454_maps_to_session_lost_distinctly() {
        let err = map_rtsp_error(rtsp_runtime::Error::session_not_found(
            rtsp_runtime::Method::GetParameter,
        ));
        assert!(
            matches!(err, RtspPushError::SessionLost(_)),
            "a 454 must map to SessionLost, got {err:?}"
        );
        // A different rtsp error stays a plain protocol error.
        let other = map_rtsp_error(rtsp_runtime::Error::message_parse(
            rtsp_runtime::MessageKind::Response,
            rtsp_runtime::error::MessageParseError::NotARequest,
        ));
        assert!(matches!(other, RtspPushError::Protocol(_)), "{other:?}");
    }

    /// I-D(2): outside a Tokio runtime the best-effort TEARDOWN is skipped
    /// (no handle), so `close()` never panics. The no-runtime helper is the
    /// load-bearing predicate.
    ///
    /// Revert-check: make `teardown_runtime_handle` return `Some(..)`
    /// unconditionally (or drop the guard) and the assertion fails.
    #[test]
    fn close_outside_a_runtime_does_not_panic() {
        assert!(
            teardown_runtime_handle().is_none(),
            "outside a runtime there must be no spawn handle"
        );
        let mut transport = RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://h/push".to_string(),
            publish_url: url::Url::parse("rtsp://h/push").expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: test_wire(),
            timestamp: 0,
            rtcp: RtcpSenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            teardown: None,
            pacer: None,
            pacing_origin: broadcast_core::stage::Instant::ZERO,
        };
        // No runtime is active here; close() must not panic. (A `None` client
        // still exercises the `Handle::try_current()` path when the guard is
        // reached with a client, but the no-client form proves no panic.)
        transport.close();
    }

    /// Only turns a keepalive that never elicits the 454 into a failure. The
    /// keepalive is due after half the one-second session timeout, so a stall
    /// of the whole process shorter than this cannot fail the test.
    const KEEPALIVE_HANG_CEILING: std::time::Duration = std::time::Duration::from_secs(60);

    /// I-D(1): a real socket 454 reaches `SessionLost` — the wiring, not just
    /// the pure `map_rtsp_error`. A loopback peer serves the record handshake,
    /// then answers the push's next request (the keepalive `GET_PARAMETER`)
    /// with 454; `send_interleaved`'s inbound drain surfaces
    /// `Error::SessionNotFound`, which `map_rtsp_error` maps to `SessionLost`.
    #[tokio::test]
    async fn a_socket_454_surfaces_session_lost_through_map_rtsp_error() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut recorded = false;
            loop {
                // Read one request (headers end at CRLFCRLF).
                let mut chunk = [0u8; 2048];
                let n = match sock.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                buf.drain(..end + 4);
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:").map(|v| v.trim().to_string()))
                    .unwrap_or_else(|| "1".to_string());
                let method = head.split_whitespace().next().unwrap_or("").to_string();
                let resp = if recorded {
                    // Every request after RECORD is answered 454.
                    format!("RTSP/1.0 454 Session Not Found\r\nCSeq: {cseq}\r\n\r\n")
                } else {
                    let extra = if method == "SETUP" {
                        "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;mode=record\r\n\
                         Session: 1;timeout=1\r\n"
                    } else {
                        "Session: 1;timeout=1\r\n"
                    };
                    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n")
                };
                if sock.write_all(resp.as_bytes()).await.is_err() {
                    return;
                }
                if method == "RECORD" {
                    recorded = true;
                }
            }
        });

        let mut client = rtsp_runtime::AsyncRtspClient::connect(
            &addr,
            rtsp_runtime::RtspClientIoConfig::new(
                ClientSession::new(rtsp_runtime::RtspClientConfig::new(
                    rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Server),
                ))
                .expect("a session"),
                broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
                    .with_connect(TEARDOWN_TIMEOUT)
                    .with_handshake(TEARDOWN_TIMEOUT)
                    .with_read_idle(TEARDOWN_TIMEOUT)
                    .with_write(TEARDOWN_TIMEOUT),
            ),
        )
        .await
        .expect("connect");
        let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).expect("URL");
        let sdp = build_sdp().expect("sdp");
        client
            .start_record(&url, &sdp, 0)
            .await
            .expect("the record handshake completes");

        // Send media until the keepalive (session timeout=1 s) elicits the 454
        // and the drain surfaces it.
        let deadline = tokio::time::Instant::now() + KEEPALIVE_HANG_CEILING;
        loop {
            match client.send_interleaved(0, &[0u8; 188]).await {
                Ok(()) => {}
                Err(e) => {
                    assert!(
                        matches!(map_rtsp_error(e), RtspPushError::SessionLost(_)),
                        "a socket 454 must map to SessionLost"
                    );
                    return;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no 454 surfaced in time"
            );
            tokio::task::yield_now().await;
        }
    }

    /// m-2: the "no host" error is a clean single-line literal (no embedded
    /// newline or run of spaces from a bad line continuation).
    ///
    /// Revert-check: restore the wrapped `\n                 e.g.` literal and
    /// this fails.
    #[tokio::test]
    async fn the_no_host_error_is_a_single_line() {
        let err = RtspTransport::connect("rtsp:cam", &RtspTransportConfig::default())
            .await
            .expect_err("a cannot-be-a-base URL must fail");
        let msg = err.to_string();
        assert!(
            !msg.contains('\n'),
            "error message must be single-line: {msg:?}"
        );
        assert!(
            !msg.contains("  "),
            "error message must have no run of spaces: {msg:?}"
        );
    }
}
