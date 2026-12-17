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
use std::time::Instant;

use broadcast_core::Serialize as _;
use broadcast_core::stage;
use broadcast_net::net::UdpOptions;
use rtp_packet::Ssrc;
use rtp_packet::payload::mp2t::{MAX_PAYLOAD, Packetiser};
use rtp_packet::rtcp::{Error as RtcpError, SenderReport};
use tokio::net::UdpSocket;
use transmux::rtp::{Mp2tRtpRow, Mp2tTransmissionClock, RtpClockOrigin};

use crate::push::PushTransport;
use crate::push::TsPushMux;
use crate::push::pacer::{PacerSpec, TsPacer};
use crate::push::rtsp::RTCP_SENDER_REPORT_INTERVAL;

/// The sequence number of a connection's first RTP datagram (RFC 3550 §5.1
/// leaves the start to the sender).
const INITIAL_SEQ: u16 = 0;

/// The 90 kHz MP2T RTP clock (RFC 2250 §2) as a timescale.
const RTP_CLOCK: broadcast_core::timescale::Timescale =
    broadcast_core::timescale!(rtp_packet::payload::mp2t::CLOCK_RATE);

/// The 32-bit space an RTP timestamp wraps in (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: broadcast_common::modular::Modulus =
    broadcast_common::modular::Modulus::new::<32>();

/// NTP seconds between the Unix and NTP epochs (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 2_208_988_800;

/// Bits in the fractional word of an NTP timestamp (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_FRACTION_BITS: u32 = 32;

/// Bytes of the RTP fixed header ahead of each datagram's payload
/// (RFC 3550 §5.1).
const RTP_HEADER_LEN: usize = 12;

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
}

/// Whether a datagram carries raw TS or RFC 2250 RTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carriage {
    Ts,
    Rtp,
}

/// A `udp://` or `rtp://` push transport: one sending datagram socket, the
/// connection's TS muxer, the PCR pacer and (for RTP) the packetiser state.
pub struct UdpTransport {
    socket: Option<UdpSocket>,
    peer: SocketAddr,
    carriage: Carriage,
    config: UdpTransportConfig,
    pacer: TsPacer,
    /// The connection's TS muxer: supplies the programme PCR PID to the
    /// pacer and the boundary between connections.
    ts_mux: TsPushMux,
    /// RTP header state (RFC 2250 §2).
    packetiser: Packetiser,
    /// The connection's SSRC and RTP clock origin.
    wire: RtpClockOrigin,
    /// The connection's random initial RTP timestamp (RFC 3550 §5.1).
    initial_offset: u32,
    /// The transmission-time RTP timetable of the stream (RFC 2250 §2).
    clock: Option<Mp2tTransmissionClock>,
    /// The RTP timestamp and send instant of the last datagram written: the
    /// periodic RTCP sender report's RTP field is that timestamp plus the
    /// time elapsed since (RFC 3550 §6.4.1).
    last_packet: Option<(u32, Instant)>,
    /// The RTP timestamp of the first datagram written.
    first_row: Option<u32>,
    /// Cumulative RTP counts and the last sender-report time.
    rtcp: RtcpStats,
    /// The periodic RTCP sender report to send next, if one is due.
    report_due: bool,
    /// Whether the first RTCP sender report is owed once a datagram goes out.
    report_owed: bool,
}

/// Cumulative RTP counts an RTCP sender report carries (RFC 3550 §6.4.1).
struct RtcpStats {
    last_report: Option<Instant>,
    packet_count: u32,
    octet_count: u32,
}

impl RtcpStats {
    fn new() -> Self {
        Self {
            last_report: None,
            packet_count: 0,
            octet_count: 0,
        }
    }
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
        let local = SocketAddr::new(
            if addr.is_ipv4() {
                IpAddr::V4(Ipv4Addr::UNSPECIFIED)
            } else {
                IpAddr::V6(Ipv6Addr::UNSPECIFIED)
            },
            0,
        );
        let std_socket =
            broadcast_net::udp_bind::bind_udp(local, &config.udp).map_err(UdpPushError::Socket)?;
        let socket = UdpSocket::from_std(std_socket).map_err(UdpPushError::Socket)?;
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        let wire = config
            .test_wire
            .unwrap_or_else(|| RtpClockOrigin::new(crate::secure_random::ssrc(), Instant::now()));
        #[cfg(not(all(test, feature = "whip", feature = "whep")))]
        let wire = RtpClockOrigin::new(crate::secure_random::ssrc(), Instant::now());
        Ok(Self {
            socket: Some(socket),
            peer: addr,
            carriage,
            pacer: TsPacer::new_infallible(
                config
                    .pacer
                    .resolve()
                    .unwrap_or_else(|_| crate::push::pacer::pacer_defaults()),
            ),
            config: config.clone(),
            ts_mux: TsPushMux::new(),
            packetiser: Packetiser::new(wire.ssrc, INITIAL_SEQ),
            wire,
            initial_offset: crate::secure_random::ssrc(),
            clock: None,
            last_packet: None,
            first_row: None,
            rtcp: RtcpStats::new(),
            report_due: false,
            report_owed: false,
        })
    }

    /// Feed one muxed payload of whole TS packets into the pacer and return
    /// the datagrams to send once the pacer releases it, each with its RTP
    /// timestamp (for raw TS, the payload's single stamp is `None`).
    fn prepare(&mut self, data: &[u8]) -> Result<Vec<(Vec<u8>, u32)>, UdpPushError> {
        if !data.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(UdpPushError::NotTsAligned);
        }
        let pcr_pid = self.ts_mux.pcr_pid();
        let now = stage::Instant::from_instant(Instant::now(), Instant::now());
        self.pacer
            .observe(data, pcr_pid.map(|pid| pid.value()), now);
        match self.carriage {
            Carriage::Ts => {
                let chunk = usize::from(self.config.datagram_packets) * mpeg_ts::ts::TS_PACKET_SIZE;
                Ok(data
                    .chunks(chunk.max(mpeg_ts::ts::TS_PACKET_SIZE))
                    .map(|d| (d.to_vec(), self.initial_offset))
                    .collect())
            }
            Carriage::Rtp => self.rtp_datagrams(data),
        }
    }

    /// The RFC 2250 §2 datagrams of one payload, each row's RTP timestamp the
    /// transmission time of its first TS byte on the PCR timeline.
    ///
    /// The transmission clock hands out rows of up to seven TS packets; for a
    /// smaller configured datagram size each row is split at that size, every
    /// piece stamped with the row's timestamp (the row's first byte is no
    /// later than any piece's first byte, and the pieces leave together).
    fn rtp_datagrams(&mut self, data: &[u8]) -> Result<Vec<(Vec<u8>, u32)>, UdpPushError> {
        let max_row = usize::from(self.config.datagram_packets.min(MAX_DATAGRAM_PACKETS))
            * mpeg_ts::ts::TS_PACKET_SIZE;
        let max_row = max_row.clamp(mpeg_ts::ts::TS_PACKET_SIZE, MAX_PAYLOAD);
        if let Some(pcr_pid) = self.ts_mux.pcr_pid() {
            match &mut self.clock {
                Some(clock) => clock.set_pcr_pid(pcr_pid),
                None => {
                    self.clock = Some(Mp2tTransmissionClock::new(
                        self.initial_offset,
                        pcr_pid,
                        crate::defaults::PCR_MAX_STEP,
                    ));
                }
            }
        }
        let rows: Vec<Mp2tRtpRow> = match &mut self.clock {
            Some(clock) => clock.push(data, |event| {
                tracing::debug!(%event, packet = event.packet(), "UDP/RTP push PCR timeline");
            }),
            None => data
                .chunks(max_row)
                .map(|row| Mp2tRtpRow {
                    payload: bytes::Bytes::copy_from_slice(row),
                    timestamp: self.initial_offset,
                })
                .collect(),
        };
        let mut datagrams = Vec::new();
        for row in &rows {
            for piece in row.payload.chunks(max_row) {
                for packet in self.packetiser.packetise(piece, row.timestamp)? {
                    datagrams.push((packet, row.timestamp));
                }
            }
        }
        Ok(datagrams)
    }

    async fn send_datagrams(&mut self, datagrams: &[Vec<u8>]) -> Result<(), UdpPushError> {
        let socket = self.socket.as_ref().ok_or(UdpPushError::Closed)?;
        for datagram in datagrams {
            socket
                .send_to(datagram, self.peer)
                .await
                .map_err(UdpPushError::Send)?;
        }
        Ok(())
    }

    /// Build and send the periodic RTCP sender report (RFC 3550 §6.4.1) on
    /// the data socket after each RTP payload once the interval elapsed.
    async fn maybe_send_report(&mut self) -> Result<(), UdpPushError> {
        if self.carriage != Carriage::Rtp {
            return Ok(());
        }
        if self.report_owed
            && let Some(first) = self.first_row
        {
            self.report_owed = false;
            let report = self.sender_report_bytes(first)?;
            self.write_report(&report).await?;
        }
        if self.report_due {
            self.report_due = false;
            let now = Instant::now();
            let (base, elapsed_ticks) = match self.last_packet {
                Some((stamp, at)) => {
                    let elapsed = now.saturating_duration_since(at);
                    let ticks = broadcast_core::timescale::from_duration(
                        elapsed,
                        RTP_CLOCK,
                        broadcast_core::timescale::Rounding::Floor,
                    );
                    (stamp, ticks)
                }
                None => (self.initial_offset, 0),
            };
            let rtp_timestamp =
                u32::try_from(RTP_TIMESTAMP_SPACE.add(u64::from(base), elapsed_ticks))
                    .unwrap_or(base);
            let report = self.sender_report_bytes(rtp_timestamp)?;
            self.write_report(&report).await?;
        }
        Ok(())
    }

    fn sender_report_bytes(&self, rtp_timestamp: u32) -> Result<Vec<u8>, UdpPushError> {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let ntp_msw = wall.as_secs().wrapping_add(NTP_UNIX_EPOCH_OFFSET_SECS) as u32;
        let ntp_lsw = ((u64::from(wall.subsec_nanos()) << NTP_FRACTION_BITS)
            / broadcast_core::units::NANOS_PER_SEC) as u32;
        let report = SenderReport::new(
            Ssrc::new(self.wire.ssrc),
            ntp_msw,
            ntp_lsw,
            rtp_timestamp,
            self.rtcp.packet_count,
            self.rtcp.octet_count,
            Vec::new(),
        );
        let mut bytes = vec![0u8; report.serialized_len()];
        let written = report
            .serialize_into(&mut bytes)
            .map_err(UdpPushError::SenderReport)?;
        bytes.truncate(written);
        Ok(bytes)
    }

    async fn write_report(&mut self, report: &[u8]) -> Result<(), UdpPushError> {
        let socket = self.socket.as_ref().ok_or(UdpPushError::Closed)?;
        socket
            .send_to(report, self.peer)
            .await
            .map_err(UdpPushError::Send)?;
        let _ = &self.rtcp.last_report;
        self.rtcp.last_report = Some(Instant::now());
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
        let datagrams = self.prepare(data)?;
        if datagrams.is_empty() {
            return Ok(());
        }
        self.pacer.wait().await;
        let wire: Vec<Vec<u8>> = datagrams.iter().map(|(d, _)| d.clone()).collect();
        let stamps: Vec<u32> = datagrams.iter().map(|(_, s)| *s).collect();
        self.send_datagrams(&wire).await?;
        if self.carriage == Carriage::Rtp {
            let datagrams: Vec<(Vec<u8>, u32)> = wire.into_iter().zip(stamps).collect();
            let octets: usize = datagrams
                .iter()
                .map(|(d, _)| d.len().saturating_sub(RTP_HEADER_LEN))
                .sum();
            self.rtcp.packet_count = self
                .rtcp
                .packet_count
                .saturating_add(u32::try_from(datagrams.len()).unwrap_or(u32::MAX));
            self.rtcp.octet_count = self
                .rtcp
                .octet_count
                .saturating_add(u32::try_from(octets).unwrap_or(u32::MAX));
            let last_stamp = datagrams
                .last()
                .map_or(self.initial_offset, |(_, stamp)| *stamp);
            self.last_packet = Some((last_stamp, Instant::now()));
            if self.first_row.is_none() {
                self.first_row = Some(datagrams[0].1);
                self.report_owed = true;
            }
            let due = self
                .rtcp
                .last_report
                .is_none_or(|at| at.elapsed() >= RTCP_SENDER_REPORT_INTERVAL);
            if due && self.rtcp.last_report.is_some() {
                self.report_due = true;
            }
            self.maybe_send_report().await?;
        }
        Ok(())
    }

    fn close(&mut self) {
        self.socket = None;
    }
}
