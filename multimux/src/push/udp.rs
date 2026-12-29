//! UDP and RTP push transports (issue #5018): send the muxed MPEG-2 TS
//! packets to a unicast or multicast destination.
//!
//! - `udp://host:port`: raw TS, `datagram_packets` whole 188-byte packets per
//!   datagram (1 to 7, default 7).
//! - `rtp://host:port`: RFC 2250 §2 through
//!   [`rtp_packet::payload::mp2t::Packetiser`] (payload type 33, 90 kHz
//!   clock). Each row's RTP timestamp is the transmission time of its first
//!   TS byte on the programme's PCR timeline, mapped by
//!   [`transmux::rtp::Mp2tTransmissionClock`] — the clock the RTSP push uses.
//!
//! Both are paced by the PCR pacer (`buffering_runtime::pacer::PcrPacer` on
//! the live-edge preset): every TS packet is observed with its PCR and the
//! datagrams are sent at the payload's release instant. The socket is opened
//! through [`broadcast_net::udp_bind::bind_udp`] with the route's
//! [`UdpOptions`].

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use broadcast_core::stage::Instant as StageInstant;
use broadcast_net::net::UdpOptions;
use rtp_packet::rtcp::Error as RtcpError;
use tokio::net::UdpSocket;
use transmux::rtp::RtpClockOrigin;

use crate::push::PushTransport;
use crate::push::TsPushMux;
use crate::push::WriteOutcome;
use crate::push::pacer::{PacerSpec, TsPacer};

/// Whole TS packets one datagram on the wire may carry, the RFC 2250 §2
/// maximum on the RTP (MP2T) payload format.
const MAX_DATAGRAM_PACKETS: u8 = rtp_packet::payload::mp2t::TS_PACKETS_PER_PACKET as u8;

/// A `udp://` or `rtp://` push target's configuration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct UdpTransportConfig {
    /// Socket options the sending socket is bound with, multicast TTL and
    /// send interface included.
    pub udp: UdpOptions,
    /// Whole 188-byte TS packets per datagram, 1 to 7.
    pub datagram_packets: u8,
    /// Pacer limits over the live-edge preset.
    pub pacer: PacerSpec,
    /// A fixed SSRC and RTP clock origin for a recorded golden (tests only).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub test_wire: Option<crate::push::rtsp::RtpWireState>,
}

impl Default for UdpTransportConfig {
    fn default() -> Self {
        Self {
            udp: UdpOptions::new(),
            datagram_packets: crate::defaults::PUSH_DATAGRAM_PACKETS,
            pacer: PacerSpec::live_edge(),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            test_wire: None,
        }
    }
}

impl UdpTransportConfig {
    /// Set the socket options.
    #[must_use]
    pub fn with_udp(mut self, udp: UdpOptions) -> Self {
        self.udp = udp;
        self
    }

    /// Set the TS packets per datagram (1 to 7).
    #[must_use]
    pub fn with_datagram_packets(mut self, datagram_packets: u8) -> Self {
        self.datagram_packets = datagram_packets;
        self
    }

    /// Set the pacer limits.
    #[must_use]
    pub fn with_pacer(mut self, pacer: PacerSpec) -> Self {
        self.pacer = pacer;
        self
    }
}

/// Errors of the UDP and RTP push transports.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum UdpPushError {
    /// The push URL is not a `udp://`/`rtp://` host:port address.
    #[error("bad udp/rtp push URL: {0}")]
    Url(String),
    /// The host resolved to no address.
    #[error("udp/rtp push host {0:?} resolves to no address")]
    NoAddress(String),
    /// The socket options or bind failed.
    #[error("udp/rtp push socket: {0}")]
    Socket(#[from] std::io::Error),
    /// A datagram send failed.
    #[error("udp/rtp push send: {0}")]
    Send(#[source] std::io::Error),
    /// Packetising TS into RTP failed.
    #[error(transparent)]
    Packetise(#[from] rtp_packet::Error),
    /// An RTCP sender report could not be serialized.
    #[error(transparent)]
    SenderReport(#[from] RtcpError),
    /// The payload is not a whole number of 188-byte TS packets.
    #[error("push payload is not a whole number of 188-byte TS packets")]
    NotTsAligned,
    /// The transport was closed.
    #[error("push transport closed")]
    Closed,
    /// The configured PCR pacer limits were refused: the key or the
    /// pacer's own message.
    #[error("invalid pacer configuration: {0}")]
    Pacer(String),
}

/// Whether a datagram carries raw TS or RFC 2250 RTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carriage {
    Ts,
    Rtp,
}

/// A test seam for the datagram send: replaces the socket's `send_to`, so a
/// test can make a send block, fail or record what left.
#[cfg(all(test, feature = "whip", feature = "whep"))]
#[async_trait::async_trait]
pub(crate) trait TestSend: Send {
    async fn send_to(&mut self, datagram: &[u8], dst: SocketAddr) -> std::io::Result<usize>;
}

/// A `udp://` or `rtp://` push transport: one sending datagram socket, the
/// connection's TS muxer, the PCR pacer and (for RTP) the packetiser state.
pub struct UdpTransport {
    socket: Option<UdpSocket>,
    /// The RTP data destination (RFC 3550 §5.1).
    peer: SocketAddr,
    /// The RTCP destination: the same address on the destination port + 1
    /// (RFC 3550 §11; there is no RTCP-mux option in this branch).
    rtcp_peer: SocketAddr,
    carriage: Carriage,
    config: UdpTransportConfig,
    pacer: TsPacer,
    /// The connection's TS muxer: supplies the programme PCR PID to the
    /// pacer and the boundary between connections.
    ts_mux: TsPushMux,
    /// The connection's random initial RTP timestamp (RFC 3550 §5.1).
    initial_offset: u32,
    /// The shared RTP-over-TS sender (RFC 2250 §2): sequence, transmission
    /// clock, counts and RTCP sender-report state.
    sender: buffering_runtime::pacer::TsRtpSender,
    /// The message being written: its datagrams, each one's release instant
    /// and how many have left the socket. It survives a cancelled or stalled
    /// write so the next call resumes at the first unsent datagram.
    pending: Option<PendingWrite>,
    /// Test seam for the datagram send (`None` in production: the socket).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    test_sender: Option<Box<dyn TestSend>>,
}

/// One datagram of a message being written: the wire bytes (RTP-wrapped for
/// the RTP carriage, raw TS packets for the TS carriage), the RTP timestamp,
/// the sequence number it carries, its payload octets and the instant the
/// pacer releases it.
struct PendingDatagram {
    payload: Vec<u8>,
    stamp: u32,
    release: Option<StageInstant>,
    sequence: Option<u16>,
    octets: usize,
}

/// The datagrams of one message being written and the index of the first one
/// not yet sent.
struct PendingWrite {
    datagrams: Vec<PendingDatagram>,
    next: usize,
}

/// The next pending datagram to write: its index in the pending list, the
/// payload bytes, the RTP timestamp, the sequence number it carries, its
/// payload octets and the release instant.
struct PendingStep {
    index: usize,
    payload: Vec<u8>,
    stamp: u32,
    sequence: Option<u16>,
    octets: usize,
    release: Option<StageInstant>,
}

/// Why a bounded message write stopped.
enum WriteStop {
    TimedOut,
    Error(UdpPushError),
}

impl std::fmt::Debug for UdpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpTransport")
            .field("connected", &self.socket.is_some())
            .field("carriage", &self.carriage)
            .finish()
    }
}

impl UdpTransport {
    /// The local address the sending socket is bound to: the source address
    /// its datagrams carry. The OS picks the port; the host is unspecified
    /// (`0.0.0.0` or `::`) unless the destination's family requires it, so a
    /// datagram's source is this port on the destination's address.
    ///
    /// # Errors
    ///
    /// [`UdpPushError::Closed`] once the transport is closed, or the socket's
    /// address could not be read.
    pub fn local_addr(&self) -> Result<SocketAddr, UdpPushError> {
        let socket = self.socket.as_ref().ok_or(UdpPushError::Closed)?;
        socket.local_addr().map_err(UdpPushError::Socket)
    }

    /// Parse a `udp://host:port` or `rtp://host:port` URL into its address
    /// and carriage.
    ///
    /// # Errors
    ///
    /// [`UdpPushError::Url`] for a URL of another scheme, with no host or
    /// with no explicit port.
    pub(crate) fn parse_url(url: &str) -> Result<(SocketAddr, Carriage), UdpPushError> {
        let parsed = url::Url::parse(url).map_err(|e| UdpPushError::Url(e.to_string()))?;
        let carriage = match parsed.scheme() {
            "udp" => Carriage::Ts,
            "rtp" => Carriage::Rtp,
            other => {
                return Err(UdpPushError::Url(format!(
                    "scheme must be udp or rtp, got {other:?}"
                )));
            }
        };
        let host = parsed
            .host()
            .ok_or_else(|| UdpPushError::Url("expected udp://host:port".into()))?;
        let port = parsed
            .port()
            .ok_or_else(|| UdpPushError::Url("expected an explicit port".into()))?;
        if carriage == Carriage::Rtp && port.checked_add(1).is_none() {
            return Err(UdpPushError::Url(format!(
                "an rtp:// destination needs its RTCP port (port + 1, RFC 3550 section 11); \
                 port {port} has none"
            )));
        }
        let ip = match host {
            url::Host::Ipv4(v4) => IpAddr::V4(v4),
            url::Host::Ipv6(v6) => IpAddr::V6(v6),
            url::Host::Domain(name) => {
                if let Ok(v4) = name.parse::<Ipv4Addr>() {
                    IpAddr::V4(v4)
                } else if let Ok(v6) = name
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<Ipv6Addr>()
                {
                    IpAddr::V6(v6)
                } else {
                    return Err(UdpPushError::Url(format!(
                        "host {name:?} is not an IP address (provide the destination IP)"
                    )));
                }
            }
        };
        Ok((SocketAddr::new(ip, port), carriage))
    }

    /// Resolve `url` and open the sending socket through
    /// [`broadcast_net::udp_bind::bind_udp`].
    async fn open(url: &str, config: &UdpTransportConfig) -> Result<Self, UdpPushError> {
        let (addr, carriage) = Self::parse_url(url)?;
        Self::open_addr(addr, carriage, config).await
    }

    async fn open_addr(
        addr: SocketAddr,
        carriage: Carriage,
        config: &UdpTransportConfig,
    ) -> Result<Self, UdpPushError> {
        if !(1..=MAX_DATAGRAM_PACKETS).contains(&config.datagram_packets) {
            return Err(UdpPushError::Url(format!(
                "datagram_packets must be 1 to {MAX_DATAGRAM_PACKETS}, got {}",
                config.datagram_packets
            )));
        }
        let rtcp_peer = match carriage {
            Carriage::Ts => addr,
            Carriage::Rtp => {
                let rtcp_port = addr.port().checked_add(1).ok_or_else(|| {
                    UdpPushError::Url("destination port has no RTCP port (+1)".into())
                })?;
                SocketAddr::new(addr.ip(), rtcp_port)
            }
        };
        let local = SocketAddr::new(
            if addr.is_ipv4() {
                IpAddr::V4(Ipv4Addr::UNSPECIFIED)
            } else {
                IpAddr::V6(Ipv6Addr::UNSPECIFIED)
            },
            0,
        );
        let pacer_config = config
            .pacer
            .resolve()
            .map_err(|key| UdpPushError::Pacer(key.to_string()))?;
        let pacer =
            TsPacer::new(pacer_config).map_err(|error| UdpPushError::Pacer(error.to_string()))?;
        let std_socket =
            broadcast_net::udp_bind::bind_udp(local, &config.udp).map_err(UdpPushError::Socket)?;
        let socket = UdpSocket::from_std(std_socket).map_err(UdpPushError::Socket)?;
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        let wire = config
            .test_wire
            .unwrap_or_else(|| RtpClockOrigin::new(crate::secure_random::ssrc(), Instant::now()));
        #[cfg(not(all(test, feature = "whip", feature = "whep")))]
        let wire = RtpClockOrigin::new(crate::secure_random::ssrc(), Instant::now());
        let initial_offset = crate::secure_random::ssrc();
        let sender = buffering_runtime::pacer::TsRtpSender::new(
            buffering_runtime::pacer::TsRtpSenderConfig::for_stream(
                wire.ssrc,
                crate::push::rtp_initial_seq(),
                initial_offset,
                pacer.pcr_step_max(),
            ),
        );
        Ok(Self {
            socket: Some(socket),
            peer: addr,
            rtcp_peer,
            carriage,
            pacer,
            config: config.clone(),
            ts_mux: TsPushMux::new(),
            initial_offset,
            sender,
            pending: None,
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            test_sender: None,
        })
    }

    /// Inject a test sender in place of the socket's `send_to`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn set_test_sender(&mut self, sender: Box<dyn TestSend>) {
        self.test_sender = Some(sender);
    }

    /// The PCR PID of the announced track set (test hook for crafted
    /// TS packets).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn pcr_pid_for_test(&self) -> Option<u16> {
        self.ts_mux.pcr_pid().map(|pid| pid.value())
    }

    /// The whole-TS-packet payload split into its datagrams: chunks of
    /// `datagram_packets` TS packets for raw TS; RFC 2250 §2 RTP packets for
    /// RTP (the shared sender), each with the transmission time of its first
    /// TS byte on the PCR timeline and its release instant.
    fn datagrams(
        &mut self,
        data: &[u8],
        releases: &[StageInstant],
    ) -> Result<Vec<PendingDatagram>, UdpPushError> {
        let packets = self.config.datagram_packets.min(MAX_DATAGRAM_PACKETS);
        match self.carriage {
            Carriage::Ts => {
                let chunk = usize::from(packets.max(1)) * mpeg_ts::ts::TS_PACKET_SIZE;
                Ok(data
                    .chunks(chunk)
                    .enumerate()
                    .map(|(index, d)| PendingDatagram {
                        payload: d.to_vec(),
                        stamp: self.initial_offset,
                        release: releases.get(index).copied(),
                        sequence: None,
                        octets: d.len(),
                    })
                    .collect())
            }
            Carriage::Rtp => {
                let pcr_pid = self.ts_mux.pcr_pid();
                let planned = self
                    .sender
                    .plan(data, pcr_pid, releases, usize::from(packets.max(1)))
                    .map_err(|_| UdpPushError::NotTsAligned)?;
                Ok(planned
                    .into_iter()
                    .map(|packet| PendingDatagram {
                        payload: packet.bytes,
                        stamp: packet.timestamp,
                        release: packet.release,
                        sequence: Some(packet.sequence),
                        octets: packet.octets,
                    })
                    .collect())
            }
        }
    }

    /// Send one datagram to `dst` through the socket, or the injected test
    /// sender.
    async fn send_to(&mut self, datagram: &[u8], dst: SocketAddr) -> Result<(), UdpPushError> {
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        if let Some(sender) = self.test_sender.as_mut() {
            sender
                .send_to(datagram, dst)
                .await
                .map_err(UdpPushError::Send)?;
            return Ok(());
        }
        let socket = self.socket.as_ref().ok_or(UdpPushError::Closed)?;
        socket
            .send_to(datagram, dst)
            .await
            .map_err(UdpPushError::Send)?;
        Ok(())
    }

    async fn send_one(&mut self, datagram: &[u8]) -> Result<(), UdpPushError> {
        let peer = self.peer;
        self.send_to(datagram, peer).await
    }

    /// The next datagram of the message being written: its index in the
    /// pending list, payload bytes, RTP timestamp, sequence number it
    /// carries, payload octets and release instant.
    fn next_pending(&self) -> Option<PendingStep> {
        self.pending.as_ref().and_then(|pending| {
            pending
                .datagrams
                .get(pending.next)
                .map(|datagram| PendingStep {
                    index: pending.next,
                    payload: datagram.payload.clone(),
                    stamp: datagram.stamp,
                    sequence: datagram.sequence,
                    octets: datagram.octets,
                    release: datagram.release,
                })
        })
    }

    /// Write one message's datagrams, each at the instant the pacer gives it,
    /// with every individual datagram send bounded by `limit` (a pacer wait
    /// is never bounded nor counted). A cancelled or stalled write leaves the
    /// unsent datagrams pending so the next call resumes at the first unsent
    /// one; once the whole message has left, the RTCP sender report is
    /// written if due.
    async fn write_inner(&mut self, data: &[u8], limit: Option<Duration>) -> Result<(), WriteStop> {
        if !data.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(WriteStop::Error(UdpPushError::NotTsAligned));
        }
        if self.pending.is_none() {
            let pcr_pid = self.ts_mux.pcr_pid().map(|pid| pid.value());
            let per = usize::from(self.config.datagram_packets.clamp(1, MAX_DATAGRAM_PACKETS));
            let releases = self.pacer.observe(data, pcr_pid, per);
            let datagrams = self.datagrams(data, &releases).map_err(WriteStop::Error)?;
            self.pending = Some(PendingWrite { datagrams, next: 0 });
        }
        while let Some(PendingStep {
            index,
            payload,
            stamp,
            sequence,
            octets,
            release,
        }) = self.next_pending()
        {
            if let Some(at) = release {
                self.pacer.wait_until(at).await;
            }
            let send = self.send_one(&payload);
            match limit {
                Some(limit) => match tokio::time::timeout(limit, send).await {
                    Ok(result) => result.map_err(WriteStop::Error)?,
                    Err(_) => return Err(WriteStop::TimedOut),
                },
                None => send.await.map_err(WriteStop::Error)?,
            }
            if let Some(pending) = self.pending.as_mut() {
                pending.next = index + 1;
            }
            if self.carriage == Carriage::Rtp {
                self.sender
                    .sent_fields(stamp, sequence.unwrap_or(0), octets, self.pacer.now());
            }
        }
        // Every data datagram has left: the pending message, with none left
        // to send, now stands for the sender report step alone. A cancel or
        // stall during that send leaves it so, and the retry of the message
        // sends the report, never the data again.
        if self.carriage == Carriage::Rtp {
            self.maybe_send_report(limit).await?;
        }
        self.pending = None;
        Ok(())
    }

    /// Build and send the RTCP sender reports (RFC 3550 §6.4.1): the first
    /// report once a datagram has gone out, then the periodic one once the
    /// interval elapsed. A report goes to the RTCP port, the destination port
    /// plus one (RFC 3550 §11), and its send is bounded by the same per-write
    /// `limit` as a datagram. The report flags commit only after the send
    /// succeeded.
    async fn maybe_send_report(&mut self, limit: Option<Duration>) -> Result<(), WriteStop> {
        if self.carriage != Carriage::Rtp {
            return Ok(());
        }
        let wall = crate::push::unix_now();
        let now = self.pacer.now();
        if self.sender.owes_first_report() {
            let report = self
                .sender
                .first_report(wall)
                .ok_or(WriteStop::Error(UdpPushError::NotTsAligned))?
                .map_err(|e| WriteStop::Error(UdpPushError::SenderReport(e)))?;
            self.write_report(&report, limit).await?;
            self.sender.reported_first(self.pacer.now());
        }
        if self.sender.report_due(now, false) {
            let report = self
                .sender
                .due_report(wall, now)
                .map_err(|e| WriteStop::Error(UdpPushError::SenderReport(e)))?;
            self.write_report(&report, limit).await?;
            self.sender.reported(self.pacer.now());
        }
        Ok(())
    }

    /// Send one RTCP sender report to the RTCP port, bounded by `limit` when
    /// given (the same per-write bound as a datagram).
    async fn write_report(
        &mut self,
        report: &[u8],
        limit: Option<Duration>,
    ) -> Result<(), WriteStop> {
        let peer = self.rtcp_peer;
        let send = self.send_to(report, peer);
        match limit {
            Some(limit) => match tokio::time::timeout(limit, send).await {
                Ok(result) => result.map_err(WriteStop::Error)?,
                Err(_) => return Err(WriteStop::TimedOut),
            },
            None => send.await.map_err(WriteStop::Error)?,
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl PushTransport for UdpTransport {
    type Config = UdpTransportConfig;
    type Error = UdpPushError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        Self::open(url, config).await
    }

    fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
        Some(&mut self.ts_mux)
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

    /// A datagram is the wire unit and the unsent datagrams of a cut-off
    /// message stay pending, so the next write resumes at the first of them.
    fn resumes_interrupted_writes(&self) -> bool {
        true
    }

    fn close(&mut self) {
        self.socket = None;
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use broadcast_core::Parse as _;
    use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};
    use rtp_packet::RtpPacket;
    use tokio::sync::mpsc;

    fn pcr_packet(pid: u16, pcr_27mhz: u64) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = 0x10;
        let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    fn plain_packet(pid: u16) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x10;
        pkt
    }

    fn avc_spec() -> transmux::ir::TrackSpec {
        transmux::ir::TrackSpec::new(
            broadcast_core::ids::TrackId::new(1),
            broadcast_core::timescale::Timescale::new(90_000).expect("timescale"),
            transmux::CodecConfig::Avc {
                config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                    configuration_version: 1,
                    profile_indication: 0x42,
                    profile_compatibility: 0,
                    level_indication: 0x1f,
                    length_size_minus_one: 3,
                    sps: Vec::new(),
                    pps: Vec::new(),
                    chroma_format: None,
                    bit_depth_luma_minus8: None,
                    bit_depth_chroma_minus8: None,
                    sps_ext: Vec::new(),
                }),
                width: 0,
                height: 0,
            },
        )
    }

    fn ms(n: u64) -> u64 {
        n * 27_000
    }

    /// Every datagram the receiver task forwards, waiting on the real clock
    /// (the paused test clock would fire a receive timeout before the socket's
    /// readiness reaches the receiver task, under load), then pausing again.
    async fn drain_real_time(rx: &mut mpsc::Receiver<Vec<u8>>) -> Vec<Vec<u8>> {
        const IDLE: Duration = Duration::from_millis(100);
        tokio::time::resume();
        let mut datagrams = Vec::new();
        while let Ok(Some(datagram)) = tokio::time::timeout(IDLE, rx.recv()).await {
            datagrams.push(datagram);
        }
        tokio::time::pause();
        datagrams
    }

    /// A message cancelled after some of its datagrams have left resumes at
    /// the first unsent datagram on the next call: nothing goes out twice and
    /// the RTP sequence stays gapless.
    #[tokio::test(start_paused = true)]
    async fn a_partly_sent_message_resumes_at_the_first_unsent_datagram() {
        let socket = UdpSocket::bind(("127.0.0.1", 0)).await.expect("bind");
        let addr = socket.local_addr().expect("addr");
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                match socket.recv_from(&mut buf).await {
                    Ok((n, _)) => {
                        let datagram = buf[..n].to_vec();
                        if RtpPacket::parse(&datagram).is_ok_and(|p| {
                            p.payload_type == rtp_packet::payload::mp2t::PAYLOAD_TYPE
                        }) && tx.send(datagram).await.is_err()
                        {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        });
        let config = UdpTransportConfig::default().with_datagram_packets(1);
        let mut transport = UdpTransport::connect(&format!("rtp://{addr}"), &config)
            .await
            .expect("connect");
        crate::push::MediaMuxer::set_tracks(&mut transport.ts_mux, &[avc_spec()])
            .expect("announce a track");
        let pid = transport.ts_mux.pcr_pid().expect("a PCR PID").value();
        let mut chunk = Vec::new();
        chunk.extend(pcr_packet(pid, ms(1_000)));
        chunk.extend(plain_packet(pid));
        chunk.extend(pcr_packet(pid, ms(1_040)));
        chunk.extend(plain_packet(pid));

        // Cancel the write 20 ms in: the first two datagrams (released at 0)
        // have left, the third (released at 40 ms) has not.
        {
            let mut write = Box::pin(transport.send(&chunk));
            tokio::select! {
                result = &mut write => panic!("the paced write finished too early: {result:?}"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
        let mut packets = drain_real_time(&mut rx).await;
        assert_eq!(packets.len(), 2, "two datagrams left before the cancel");

        // Retry: resumes at the third datagram, never resending the first two.
        transport.send(&chunk).await.expect("retry the message");
        packets.extend(drain_real_time(&mut rx).await);
        assert_eq!(
            packets.len(),
            4,
            "a resumed message sends only its unsent datagrams (no duplicates)"
        );
        let mut seq: Option<u16> = None;
        let mut payloads = Vec::new();
        for datagram in &packets {
            let packet = RtpPacket::parse(datagram).expect("RTP packet");
            if let Some(prev) = seq {
                assert_eq!(packet.sequence_number.get(), prev.wrapping_add(1));
            }
            seq = Some(packet.sequence_number.get());
            payloads.extend_from_slice(packet.payload);
        }
        assert_eq!(
            payloads, chunk,
            "every TS packet sent exactly once, in order"
        );
        let _ = TsPacket::parse(&chunk[..TS_PACKET_SIZE]);
    }
}
