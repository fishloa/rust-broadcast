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
//! the SDP's media section and each packet's 90 kHz timestamp — the target
//! transmission time of its first TS byte on the muxer's PCR schedule
//! (RFC 2250 §2; ETSI TS 102 034 Annex A), mapped to RTP timestamps by
//! [`transmux::rtp::Mp2tTransmissionClock`] — and nothing else.
//!
//! # `rtsps://` (TLS)
//!
//! An `rtsps://` target runs over TLS from the first byte
//! ([`rtsp_runtime::AsyncRtspClient::connect_tls`]), on port 322 when the URL names none. The
//! server's certificate is verified against the operating system's trust store and the URL's
//! host, as for an `rtsps://` source; a refused certificate or a failed handshake fails the
//! connect, never falling back to plain TCP. Without this crate's `tls` feature the target is
//! refused when the configuration is read.

use crate::push::PushTransport;
use crate::push::pacer::TsPacer;
use broadcast_auth::Credentials;
use broadcast_common::sdp::{SdpMedia, SdpMediaType};
use rtsp_runtime::client::{ClientEvent, ClientSession};
use rtsp_runtime::sdp::session_description;

use rtp_packet::payload::mp2t::PAYLOAD_TYPE as MP2T_PT;
use rtp_packet::rtcp::Error as RtcpError;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use transmux::ir::TrackSpec;

use crate::push::WriteOutcome;
pub use crate::push::rtcp::RTCP_SENDER_REPORT_INTERVAL;
use crate::push::rtcp::SenderState;

/// The sequence number the tests' recorded golden connection starts at.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const INITIAL_SEQ: u16 = 0;

/// The scheme of RTSP over TLS (IANA).
pub(crate) const RTSPS_SCHEME: &str = "rtsps";

/// The session name (`s=`) the push's SDP carries.
const SESSION_NAME: &str = "multimux push";

/// Bound on the best-effort `TEARDOWN` sent from [`RtspTransport::close`].
const TEARDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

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
    /// Limits of the PCR pacer that schedule the release of each RTP row
    /// (live-edge preset unless overridden; the route's `pacer` keys win).
    pub pacer: crate::push::pacer::PacerSpec,
    /// See [`Self::with_tls`].
    pub(crate) tls_files: crate::config::TlsClientSpec,
    /// How an `rtsps://` server is verified, in place of `tls_files`.
    #[cfg(feature = "tls")]
    pub(crate) tls: Option<rtsp_runtime::tls::TlsClientConfig>,
    /// A fixed SSRC and RTP clock origin, so a test can record byte-exact
    /// wire output. `None` (production) draws both per connection.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub test_wire: Option<RtpWireState>,
}

/// A fresh per-connection SSRC: drawn from the OS random source, as a push
/// never negotiates one over RTCP.
fn per_connection_wire() -> RtpWireState {
    RtpWireState::new(crate::secure_random::ssrc(), Instant::now())
}

/// A fresh per-connection initial RTP timestamp (RFC 3550 §5.1: the initial
/// timestamp is a random value).
fn initial_rtp_timestamp() -> u32 {
    crate::secure_random::ssrc()
}

/// The per-connection SSRC and RTP clock origin (RFC 3550 §5.1, RFC 2250
/// §2's 90 kHz clock). Production draws both per connection; a recorded wire
/// golden pins both.
pub type RtpWireState = transmux::rtp::RtpClockOrigin;

impl Default for RtspTransportConfig {
    fn default() -> Self {
        Self {
            tls_files: crate::config::TlsClientSpec::default(),
            credentials: None,
            timeouts: crate::source::default_timeouts(),
            pacer: crate::push::pacer::PacerSpec::live_edge(),
            #[cfg(feature = "tls")]
            tls: None,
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
            .field("pacer", &self.pacer)
            .finish()
    }
}

impl RtspTransportConfig {
    /// Set the IO timeouts (SP6.1); `handshake` bounds the TLS handshake of
    /// an `rtsps://` target.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Set the PCR pacer limits.
    #[must_use]
    pub fn with_pacer(mut self, pacer: crate::push::pacer::PacerSpec) -> Self {
        self.pacer = pacer;
        self
    }

    /// Set how an `rtsps://` server is verified and what is presented to it.
    /// The files are read for each connection; the default is the platform
    /// trust store and no client certificate.
    #[must_use]
    pub fn with_tls(mut self, tls: crate::config::TlsClientSpec) -> Self {
        self.tls_files = tls;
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

/// One RTP packet of a message being written: the RFC 2250 §2 wire bytes,
/// the row's transmission-time timestamp, the row's TS octets and the instant
/// the pacer releases it.
struct PendingPacket {
    bytes: Vec<u8>,
    timestamp: u32,
    octets: usize,
    release: Option<broadcast_core::stage::Instant>,
}

/// The RTP packets of one message being written and the index of the first
/// one not yet handed to the socket.
struct PendingWrite {
    packets: Vec<PendingPacket>,
    next: usize,
}

/// The next pending RTP packet to write: its index in the pending list and
/// the packet's wire bytes, row timestamp, TS octets and release instant.
struct PendingStep {
    index: usize,
    bytes: Vec<u8>,
    timestamp: u32,
    octets: usize,
    release: Option<broadcast_core::stage::Instant>,
}

/// Why a bounded message write stopped.
enum WriteStop {
    /// An individual write did not finish within its limit.
    TimedOut,
    /// The transport reported an error.
    Error(RtspPushError),
}

/// The RTSP client of one push connection, over TCP (`rtsp://`) or TLS (`rtsps://`).
enum PushClient {
    Plain(Box<rtsp_runtime::AsyncRtspClient<TcpStream>>),
    #[cfg(feature = "tls")]
    Tls(Box<rtsp_runtime::AsyncRtspClient<rtsp_runtime::tls::TlsClientStream<TcpStream>>>),
}

impl PushClient {
    async fn options(&mut self, uri: &str) -> rtsp_runtime::Result<ClientEvent> {
        match self {
            Self::Plain(client) => client.options(uri).await,
            #[cfg(feature = "tls")]
            Self::Tls(client) => client.options(uri).await,
        }
    }

    async fn start_record(
        &mut self,
        url: &url::Url,
        sdp: &str,
        channel: u8,
    ) -> rtsp_runtime::Result<()> {
        match self {
            Self::Plain(client) => client.start_record(url, sdp, channel).await,
            #[cfg(feature = "tls")]
            Self::Tls(client) => client.start_record(url, sdp, channel).await,
        }
    }

    async fn send_interleaved(&mut self, channel: u8, payload: &[u8]) -> rtsp_runtime::Result<()> {
        match self {
            Self::Plain(client) => client.send_interleaved(channel, payload).await,
            #[cfg(feature = "tls")]
            Self::Tls(client) => client.send_interleaved(channel, payload).await,
        }
    }

    async fn teardown(&mut self, uri: &str) -> rtsp_runtime::Result<ClientEvent> {
        match self {
            Self::Plain(client) => client.teardown(uri).await,
            #[cfg(feature = "tls")]
            Self::Tls(client) => client.teardown(uri).await,
        }
    }
}

/// The `host:port` `url` names, on its scheme's default port (554, or 322 for
/// `rtsps`) when it gives none; `None` without a host.
fn dial_address(url: &url::Url) -> Option<String> {
    let host = url.host_str()?;
    let default_port = if url.scheme() == RTSPS_SCHEME {
        rtsp_runtime::RTSPS_DEFAULT_PORT
    } else {
        rtsp_runtime::RTSP_DEFAULT_PORT
    };
    Some(format!("{host}:{}", url.port().unwrap_or(default_port)))
}

/// Plain RTSP over a TCP socket whose unsent bytes are bounded the way the
/// origin bounds its connections' (`TCP_NOTSENT_LOWAT` on Linux): a peer that
/// stopped reading is felt within the push's write bound, not after the
/// kernel's megabytes have drained.
async fn connect_plain(
    addr: &str,
    io: rtsp_runtime::RtspClientIoConfig,
) -> Result<rtsp_runtime::AsyncRtspClient<TcpStream>, RtspPushError> {
    let stream = dial_plain(addr, io.timeouts.connect)
        .await
        .map_err(RtspPushError::Connect)?;
    Ok(rtsp_runtime::AsyncRtspClient::from_stream(stream, io))
}

/// Connects `addr` within `connect_timeout`, with the socket's unsent bytes
/// bounded ([`connect_plain`]).
async fn dial_plain(
    addr: &str,
    connect_timeout: std::time::Duration,
) -> Result<TcpStream, RtspConnectError> {
    let stream = match tokio::time::timeout(connect_timeout, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(RtspConnectError::Rtsp(error.into())),
        Err(_) => {
            return Err(RtspConnectError::Rtsp(rtsp_runtime::Error::timeout(
                "connect",
            )));
        }
    };
    crate::origin::write_stall::report_progress_early(&stream);
    Ok(stream)
}

#[cfg(feature = "tls")]
async fn connect_tls(
    url: &url::Url,
    addr: &str,
    config: &RtspTransportConfig,
    io: rtsp_runtime::RtspClientIoConfig,
) -> Result<PushClient, RtspConnectError> {
    let server_name = match url.host() {
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        Some(host) => host.to_string(),
        None => return Err(RtspConnectError::NoHost),
    };
    let tls = match &config.tls {
        Some(tls) => tls.clone(),
        None => crate::source::client_host::tls_client_config(&config.tls_files)
            .map_err(|(_, reason)| RtspConnectError::TlsFiles(reason))?,
    };
    let handshake_timeout = io.timeouts.handshake;
    let stream = dial_plain(addr, io.timeouts.connect).await?;
    let stream = match tokio::time::timeout(
        handshake_timeout,
        rtsp_runtime::tls::connect(stream, &server_name, &tls),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(RtspConnectError::Rtsp(error)),
        Err(_) => {
            return Err(RtspConnectError::Rtsp(rtsp_runtime::Error::timeout(
                "handshake",
            )));
        }
    };
    Ok(PushClient::Tls(Box::new(
        rtsp_runtime::AsyncRtspClient::from_stream(stream, io),
    )))
}

#[cfg(not(feature = "tls"))]
async fn connect_tls(
    _url: &url::Url,
    _addr: &str,
    _config: &RtspTransportConfig,
    _io: rtsp_runtime::RtspClientIoConfig,
) -> Result<PushClient, RtspConnectError> {
    Err(RtspConnectError::TlsNotBuilt)
}

/// The RTSP push transport: the rtsp-runtime async client adapter over an
/// owned TCP or TLS connection (SP6.1).
pub struct RtspTransport {
    /// The connected client, or `None` once closed.
    client: Option<PushClient>,
    channel: u8,
    /// The presentation URL (credentials stripped): OPTIONS/ANNOUNCE/RECORD.
    url: String,
    /// The same URL, typed, so the publish flow derives the track's control
    /// URL (RFC 2326 Appendix C.1.1) and rejects a host-less URL up front.
    publish_url: url::Url,
    /// The outgoing MP2T stream's SSRC and sequence number (RFC 2250 §2,
    /// RFC 3550 §5.1).
    stream: rtp_packet::payload::mp2t::Packetiser,
    /// The connection's SSRC and clock origin (RFC 3550 §5.1).
    wire: RtpWireState,
    /// The connection's random initial RTP timestamp (RFC 3550 §5.1).
    initial_offset: u32,
    /// The transmission-time RTP timetable of the stream (RFC 2250 §2;
    /// ISO/IEC 13818-1 §2.4.2.3): each RTP packet's timestamp is the arrival
    /// time of its first TS byte on the programme's PCR timeline, plus the
    /// initial offset. Built once the muxer knows its PCR PID.
    clock: Option<transmux::rtp::Mp2tTransmissionClock>,
    /// The RTP timestamp and send instant of the last RTP packet written: the
    /// periodic RTCP sender report's RTP field is that timestamp plus the
    /// wall time elapsed since (RFC 3550 §6.4.1).
    last_packet: Option<(u32, Instant)>,
    /// The RTP timestamp of the first RTP packet actually written: the sender
    /// report owed at RECORD pairs its NTP timestamp with this one.
    first_row: Option<u32>,
    /// Whether the sender report of RECORD is still owed (no RTP packet has
    /// been written yet).
    record_report_owed: bool,
    /// Cumulative RTP counts and the last sender-report time (RFC 3550 §6.4.1).
    rtcp: SenderState,
    /// The connection's long-lived TS muxer (issue #1024).
    ts_mux: crate::push::TsPushMux,
    /// Release schedule of the outgoing TS packets: each packet is held until
    /// the moment its PCR assigns it (ISO/IEC 13818-1 §2.4.2.3).
    pacer: TsPacer,
    /// The message being written: its RTP packets, each one's release instant
    /// and how many have left on the wire. It survives a cancelled or stalled
    /// write so the next call resumes at the first unsent packet.
    pending: Option<PendingWrite>,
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
        let Some(addr) = dial_address(&parsed) else {
            return Err(RtspPushError::Connect(RtspConnectError::NoHost));
        };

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
        let io = rtsp_runtime::RtspClientIoConfig::new(session, config.timeouts);
        let mut client = if parsed.scheme() == RTSPS_SCHEME {
            connect_tls(&parsed, &addr, config, io).await?
        } else {
            PushClient::Plain(Box::new(connect_plain(&addr, io).await?))
        };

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
        let (wire, initial_seq) = match config.test_wire {
            Some(wire) => (wire, INITIAL_SEQ),
            None => (per_connection_wire(), crate::push::rtp_initial_seq()),
        };
        #[cfg(not(all(test, feature = "whip", feature = "whep")))]
        let (wire, initial_seq) = (per_connection_wire(), crate::push::rtp_initial_seq());
        Ok(Self {
            client: Some(client),
            channel: 0,
            url: clean_url,
            publish_url: parsed,
            stream: rtp_packet::payload::mp2t::Packetiser::new(wire.ssrc, initial_seq),
            wire,
            initial_offset: initial_rtp_timestamp(),
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: match TsPacer::new(
                config.pacer.resolve().map_err(|key| {
                    RtspPushError::Connect(RtspConnectError::Pacer(key.to_string()))
                })?,
            ) {
                Ok(pacer) => pacer,
                Err(error) => {
                    return Err(RtspPushError::Connect(RtspConnectError::Pacer(
                        error.to_string(),
                    )));
                }
            },
            pending: None,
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
            match self.first_row {
                Some(first) => self.write_sender_report(first).await?,
                None => self.record_report_owed = true,
            }
        }
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
        Some(&mut self.ts_mux)
    }

    fn cut_off_cancels_closing_command(&self) -> bool {
        true
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        match self.write_inner(data, None).await {
            Ok(()) => Ok(()),
            Err(WriteStop::Error(error)) => Err(error),
            Err(WriteStop::TimedOut) => Ok(()),
        }
    }

    async fn write_message_within(
        &mut self,
        message: &[u8],
        limit: Duration,
    ) -> WriteOutcome<Self::Error> {
        match self.write_inner(message, Some(limit)).await {
            Ok(()) => WriteOutcome::Written,
            Err(WriteStop::TimedOut) => WriteOutcome::TimedOut,
            Err(WriteStop::Error(error)) => WriteOutcome::Failed(error),
        }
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

    /// A push that sent interleaved media ends its connection gracefully within `limit`:
    /// the `TEARDOWN` goes out, the write side is shut and what the server still sends is
    /// read and thrown away until it closes (a socket dropped with unread bytes is reset,
    /// which loses the media still in flight). Without media nothing was interleaved: the
    /// synchronous [`close`](Self::close) is enough.
    async fn close_gracefully_within(
        &mut self,
        limit: std::time::Duration,
    ) -> Result<(), Self::Error> {
        if self.first_row.is_none() {
            return self.close_gracefully().await;
        }
        let Some(mut client) = self.client.take() else {
            return Ok(());
        };
        if let Some(old) = self.teardown.take() {
            old.abort();
        }
        let uri = self.url.clone();
        let closed = tokio::time::timeout(limit, client.teardown(&uri)).await;
        match closed {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(map_rtsp_error(error)),
            Err(_) => {
                tracing::warn!(
                    timeout = ?limit,
                    "RTSP push close timed out sending TEARDOWN"
                );
                Ok(())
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
    /// The next packet of the message being written.
    fn next_pending(&self) -> Option<PendingStep> {
        let pending = self.pending.as_ref()?;
        let packet = pending.packets.get(pending.next)?;
        Some(PendingStep {
            index: pending.next,
            bytes: packet.bytes.clone(),
            timestamp: packet.timestamp,
            octets: packet.octets,
            release: packet.release,
        })
    }

    /// Write one message's RTP packets, each at the instant the pacer gives
    /// its row, with every individual socket write bounded by `limit` (a
    /// pacer wait is never bounded nor counted). A cancelled or stalled write
    /// leaves the unsent packets pending so the next call resumes at the
    /// first unsent one; once every packet has left, the periodic sender
    /// report is written if due.
    async fn write_inner(&mut self, data: &[u8], limit: Option<Duration>) -> Result<(), WriteStop> {
        if !data.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(WriteStop::Error(RtspPushError::Protocol(
                RtspProtocolError::NotTsAligned,
            )));
        }
        if self.pending.is_none() {
            let rows = self.rows_from_payload(data).map_err(WriteStop::Error)?;
            let pcr_pid = self.ts_mux.pcr_pid().map(|pid| pid.value());
            let releases = self.pacer.observe(
                data,
                pcr_pid,
                rtp_packet::payload::mp2t::TS_PACKETS_PER_PACKET,
            );
            let mut packets = Vec::new();
            for (row_index, row) in rows.iter().enumerate() {
                let release = releases.get(row_index).copied();
                let row_packets = self
                    .stream
                    .packetise(&row.payload, row.timestamp)
                    .map_err(|error| WriteStop::Error(RtspPushError::Protocol(error.into())))?;
                for bytes in row_packets {
                    packets.push(PendingPacket {
                        bytes,
                        timestamp: row.timestamp,
                        octets: row.payload.len(),
                        release,
                    });
                }
            }
            self.pending = Some(PendingWrite { packets, next: 0 });
        }
        let channel = self.channel;
        while let Some(PendingStep {
            index,
            bytes,
            timestamp,
            octets,
            release,
        }) = self.next_pending()
        {
            if let Some(at) = release {
                self.pacer.wait_until(at).await;
            }
            let client = self.client.as_mut().ok_or_else(|| {
                WriteStop::Error(RtspPushError::Connect(RtspConnectError::NotConnected))
            })?;
            let write = client.send_interleaved(channel, &bytes);
            let result = match limit {
                Some(limit) => match tokio::time::timeout(limit, write).await {
                    Ok(result) => result.map_err(map_rtsp_error),
                    Err(_) => return Err(WriteStop::TimedOut),
                },
                None => write.await.map_err(map_rtsp_error),
            };
            result.map_err(WriteStop::Error)?;
            if let Some(pending) = self.pending.as_mut() {
                pending.next = index + 1;
            }
            self.rtcp.count_packet(octets);
            let first_packet = self.first_row.is_none();
            if first_packet {
                self.first_row = Some(timestamp);
            }
            if first_packet && self.record_report_owed {
                self.record_report_owed = false;
                self.write_sender_report(timestamp)
                    .await
                    .map_err(WriteStop::Error)?;
            }
            self.last_packet = Some((timestamp, Instant::now()));
        }
        self.pending = None;
        let now = Instant::now();
        let due = self.rtcp.last_report().is_none() || self.rtcp.periodic_due(now);
        if due {
            self.send_sender_report().await.map_err(WriteStop::Error)?;
        }
        Ok(())
    }

    /// Send the periodic RFC 3550 §6.4.1 sender report, at
    /// [`RTCP_SENDER_REPORT_INTERVAL`] after the previous one.
    ///
    /// The report's NTP timestamp and RTP timestamp describe the same
    /// instant: the RTP timestamp is the last packet's timestamp plus the
    /// wall time elapsed since that packet was sent, on the 90 kHz clock.
    async fn send_sender_report(&mut self) -> Result<(), RtspPushError> {
        let rtp_timestamp =
            SenderState::report_timestamp(Instant::now(), self.last_packet, self.initial_offset);
        self.write_sender_report(rtp_timestamp).await
    }

    /// Write one RFC 3550 §6.4.1 sender report whose RTP timestamp is
    /// `rtp_timestamp`, paired with the NTP clock read now, on the RTCP
    /// interleaved channel.
    async fn write_sender_report(&mut self, rtp_timestamp: u32) -> Result<(), RtspPushError> {
        let now = Instant::now();
        let bytes = self
            .rtcp
            .report_bytes(self.wire.ssrc, rtp_timestamp)
            .map_err(|error| RtspPushError::Protocol(RtspProtocolError::SenderReport(error)))?;
        let channel = self.channel + 1;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| RtspPushError::Connect(RtspConnectError::NotConnected))?;
        client
            .send_interleaved(channel, &bytes)
            .await
            .map_err(map_rtsp_error)?;
        self.rtcp.reported(now);
        Ok(())
    }

    /// Ingest one payload's TS packets into the transmission-time clock and
    /// return its RTP rows, every one stamped at once; not-whole-TS-packets
    /// are refused. Before the muxer knows its PCR PID (no track announced)
    /// there is no PCR timeline: rows take the connection's initial timestamp.
    /// When the muxer moves its PCR to another PID, the clock and the pacer
    /// follow it.
    fn rows_from_payload(
        &mut self,
        data: &[u8],
    ) -> Result<Vec<transmux::rtp::Mp2tRtpRow>, RtspPushError> {
        if !data.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(RtspPushError::Protocol(RtspProtocolError::NotTsAligned));
        }
        if let Some(pcr_pid) = self.ts_mux.pcr_pid() {
            match &mut self.clock {
                Some(clock) => clock.set_pcr_pid(pcr_pid),
                None => {
                    self.clock = Some(transmux::rtp::Mp2tTransmissionClock::new(
                        self.initial_offset,
                        pcr_pid,
                        crate::defaults::PCR_MAX_STEP,
                    ));
                }
            }
        }
        Ok(match &mut self.clock {
            Some(clock) => clock.push(data, |event| {
                tracing::debug!(%event, packet = event.packet(), "RTSP push PCR timeline");
            }),
            None => data
                .chunks(rtp_packet::payload::mp2t::MAX_PAYLOAD)
                .map(|row| transmux::rtp::Mp2tRtpRow {
                    payload: bytes::Bytes::copy_from_slice(row),
                    timestamp: self.initial_offset,
                })
                .collect(),
        })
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
    /// An `rtsps://` target in a build without this crate's `tls` feature.
    #[error("rtsps needs multimux's `tls` feature, which this build does not have")]
    TlsNotBuilt,
    /// An rtsp-runtime session/control-URL failure.
    #[error(transparent)]
    Rtsp(#[from] rtsp_runtime::Error),
    /// The client has not connected (or was closed) when a send was attempted.
    #[error("not connected")]
    NotConnected,
    /// The configured PCR pacer limits were refused: the key or the
    /// pacer's own message.
    #[error("invalid pacer configuration: {0}")]
    Pacer(String),
    /// The CA file or the client certificate of an `rtsps://` target cannot
    /// be used.
    #[error("{0}")]
    TlsFiles(String),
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

    /// On Linux the push's socket caps the unsent bytes its kernel keeps
    /// (`TCP_NOTSENT_LOWAT`), the origin's bound: a peer that stopped
    /// reading fails the push's write bound instead of waiting for the
    /// megabytes the kernel's autotuning took (tcp(7), `tcp_wmem`).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn the_push_socket_caps_its_unsent_bytes_on_linux() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let _server = tokio::spawn(async move {
            if let Ok((_sock, _)) = listener.accept().await {
                std::future::pending::<()>().await;
            }
        });
        let stream = dial_plain(&addr.to_string(), std::time::Duration::from_secs(5))
            .await
            .expect("socket");
        let lowat = socket2::SockRef::from(&stream)
            .tcp_notsent_lowat()
            .expect("TCP_NOTSENT_LOWAT");
        assert_eq!(
            lowat,
            crate::origin::write_stall::MAX_UNSENT_BYTES,
            "the push socket's TCP_NOTSENT_LOWAT must be the origin's bound"
        );
    }

    /// A fixed SSRC and a fresh clock origin, so a test can assert the exact
    /// bytes (the timestamp itself is the one field a wall clock sets).
    fn test_wire() -> RtpWireState {
        RtpWireState {
            ssrc: 1,
            started: Instant::now(),
        }
    }

    fn transport_with_clock(initial_offset: u32) -> RtspTransport {
        RtspTransport {
            client: None,
            channel: 0,
            url: "rtsp://h/push".to_string(),
            publish_url: url::Url::parse("rtsp://h/push").expect("test URL"),
            stream: rtp_packet::payload::mp2t::Packetiser::new(1, INITIAL_SEQ),
            wire: test_wire(),
            initial_offset,
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: TsPacer::live_edge_at(tokio::time::Instant::now()),
            pending: None,
            teardown: None,
        }
    }

    #[test]
    fn a_target_without_a_port_dials_its_schemes_default() {
        for (url, expected) in [
            ("rtsps://relay.example/live", "relay.example:322"),
            ("RTSPS://relay.example/live", "relay.example:322"),
            ("rtsps://relay.example:554/live", "relay.example:554"),
            ("rtsps://[::1]/live", "[::1]:322"),
            ("rtsp://relay.example/live", "relay.example:554"),
        ] {
            let parsed = url::Url::parse(url).expect("test URL");
            assert_eq!(dial_address(&parsed).as_deref(), Some(expected), "{url}");
        }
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
            initial_offset: 0,
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: TsPacer::live_edge_at(tokio::time::Instant::now()),
            pending: None,
            teardown: None,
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
    /// packets, each serialized by the rtp-packet packetiser at the row's
    /// transmission time; a stream with no PCR stamps every row with the
    /// connection's initial timestamp.
    #[test]
    fn a_send_payload_becomes_mp2t_rows_of_at_most_seven_ts_packets() {
        let mut transport = transport_with_clock(7_500);
        transport.stream = rtp_packet::payload::mp2t::Packetiser::new(0xdead_beef, 0x1234);
        let mut payload = vec![0u8; MP2T_MAX_PAYLOAD + mpeg_ts::ts::TS_PACKET_SIZE];
        for (i, ts_packet) in payload.chunks_mut(mpeg_ts::ts::TS_PACKET_SIZE).enumerate() {
            ts_packet[0] = 0x47;
            ts_packet[1] = u8::try_from(i).unwrap_or(0);
        }
        let rows = transport.rows_from_payload(&payload).expect("rows");
        assert_eq!(rows.len(), 2, "a full row, then the one leftover packet");
        let mut packets = Vec::new();
        for row in &rows {
            packets.extend(
                transport
                    .stream
                    .packetise(&row.payload, row.timestamp)
                    .expect("packetise"),
            );
        }
        let first =
            <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(&packets[0]).expect("parse");
        assert_eq!(first.payload_type, MP2T_PT, "static MP2T payload type");
        assert_eq!(first.sequence_number.get(), 0x1234);
        assert_eq!(first.timestamp, 7_500);
        assert_eq!(first.ssrc.get(), 0xdead_beef);
        let second =
            <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(&packets[1]).expect("parse");
        assert_eq!(second.timestamp, 7_500);
        let mut reassembled = first.payload.to_vec();
        reassembled.extend_from_slice(second.payload);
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
            initial_offset: 0,
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: TsPacer::live_edge_at(tokio::time::Instant::now()),
            pending: None,
            teardown: None,
        };
        assert!(matches!(
            transport.rows_from_payload(&[0u8; 100]),
            Err(RtspPushError::Protocol(RtspProtocolError::NotTsAligned))
        ));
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
            initial_offset: 0,
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: TsPacer::live_edge_at(tokio::time::Instant::now()),
            pending: None,
            teardown: None,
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
            initial_offset: 0,
            clock: None,
            last_packet: None,
            first_row: None,
            record_report_owed: false,
            rtcp: SenderState::new(),
            ts_mux: crate::push::TsPushMux::new(),
            pacer: TsPacer::live_edge_at(tokio::time::Instant::now()),
            pending: None,
            teardown: None,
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

#[cfg(all(test, not(feature = "tls")))]
mod without_tls {
    use super::*;

    const URL: &str = "rtsps://operator:s3cret@127.0.0.1:1/live/key";

    #[test]
    fn an_rtsps_target_is_refused_when_the_configuration_is_read() {
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "routes": [{
                "name": "cam",
                "input": {"type": "ts_udp", "addr": "127.0.0.1:1"},
                "outputs": [{"rtsp_push": {"url": URL}}],
            }],
        }))
        .expect("the configuration parses");
        let error = config
            .validate()
            .expect_err("no TLS in this build")
            .to_string();
        assert!(error.contains("`tls` feature"), "{error}");
        assert!(!error.contains("s3cret"), "{error}");
    }

    #[tokio::test]
    async fn an_rtsps_target_is_never_dialled() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("rtsps://{}/live/key", listener.local_addr().unwrap());
        assert!(matches!(
            RtspTransport::connect(&url, &RtspTransportConfig::default()).await,
            Err(RtspPushError::Connect(RtspConnectError::TlsNotBuilt))
        ));
        let dialled = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        assert!(dialled.is_err(), "nothing may be dialled");
    }
}
