//! A sans-IO RIST Main Profile tunnel endpoint (VSF TR-06-2:2024 §5.1,
//! §5.3.2, §5.4, §5.6.2, §5.6.5, §7): it wraps the caller's UDP datagrams in
//! Reduced Overhead packets on the VSF EtherType, sends keep-alives on the
//! caller's interval, declares the tunnel down after the caller's timeout,
//! answers a Disconnect, and with the `psk` feature encrypts and decrypts
//! every payload.
//!
//! Nothing here opens a socket or reads a clock: the caller passes each
//! received datagram to [`Tunnel::on_datagram`], sends what [`Tunnel::poll`]
//! returns to the remote endpoint, reads [`Tunnel::next_event`], and calls
//! [`Tunnel::on_deadline`] at [`Tunnel::next_deadline`].
//!
//! Every packet sent carries a GRE Sequence Number (§5.1 requires one in PSK
//! mode and recommends one for multi-path operation, §5.5); its first value
//! is the caller's. A packet received in a legacy encapsulation (§10) is
//! accepted; this endpoint sends only the VSF EtherType with `RV = 010`.
//! Received full datagrams are surfaced, never routed (§5.4: processing is
//! off unless the user enables it). The JSON IP-address negotiation of
//! §5.6.4 and the Reconnect exchange of §5.6.6 that restarts it are not
//! performed; a keep-alive's JSON text and flags are reported as received.

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::error::{InvalidField, LimitExceeded};
use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Serialize};

use super::gre::{GreHeader, GrePacket, Nonce, ProtocolType, RistVersion, TunnelSeq};
use super::keep_alive::{Capabilities, KeepAlive, MacAddress};
use super::payload::{FutureNonce, ReducedOverhead, TunnelPayload, VsfPacket};
#[cfg(feature = "psk")]
use super::{gre::PskKeyLength, psk::Passphrase, psk::PskCipher};
use crate::error::Result;

/// Shortest keep-alive interval §5.6.2 allows (1 s).
pub const KEEP_ALIVE_INTERVAL_MIN: Duration = Duration::from_secs(1);
/// Longest keep-alive interval §5.6.2 allows (10 s).
pub const KEEP_ALIVE_INTERVAL_MAX: Duration = Duration::from_secs(10);
/// The tunnel timeout §5.6.2 recommends (60 s).
pub const TUNNEL_TIMEOUT: Duration = Duration::from_secs(60);
/// Fewest back-to-back keep-alives a client sends at startup (§5.6.2).
pub const STARTUP_BURST_MIN: u8 = 3;
/// Most back-to-back keep-alives a client sends at startup (§5.6.2).
pub const STARTUP_BURST_MAX: u8 = 10;
/// Keep-alives with `D = 1` sent to acknowledge a Disconnect (§5.6.5: "up
/// to 3").
pub const DISCONNECT_ACKS: u8 = 3;

/// Which end started the tunnel (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Initiates the tunnel and sends first.
    Client,
    /// Listens; sends once the client has been heard.
    Server,
}

impl Role {
    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }
}

broadcast_core::impl_spec_display!(Role);

/// Where the tunnel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TunnelState {
    /// Not started, or a server not yet contacted.
    Idle,
    /// Sending keep-alives; nothing heard yet (client).
    Connecting,
    /// Traffic heard within the timeout.
    Up,
    /// A Disconnect was sent; waiting for its acknowledgement.
    Disconnecting,
    /// Disconnected; nothing more is sent.
    Closed,
    /// Nothing heard for the timeout (§5.6.2); nothing more is sent.
    TimedOut,
}

impl TunnelState {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Up => "up",
            Self::Disconnecting => "disconnecting",
            Self::Closed => "closed",
            Self::TimedOut => "timed out",
        }
    }

    const fn sends(self) -> bool {
        matches!(self, Self::Connecting | Self::Up | Self::Disconnecting)
    }
}

broadcast_core::impl_spec_display!(TunnelState);

/// The tunnel's timings (§5.6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TunnelTimings {
    /// Period between keep-alives, 1 to 10 s.
    pub keep_alive_interval: Duration,
    /// How long without traffic before the tunnel is down.
    pub timeout: Duration,
    /// Keep-alives a client sends back to back at startup, 3 to 10.
    pub startup_burst: u8,
}

impl TunnelTimings {
    /// §5.6.2's values: the shortest interval, the recommended timeout and
    /// the smallest startup burst.
    #[must_use]
    pub const fn tr06_2() -> Self {
        Self {
            keep_alive_interval: KEEP_ALIVE_INTERVAL_MIN,
            timeout: TUNNEL_TIMEOUT,
            startup_burst: STARTUP_BURST_MIN,
        }
    }

    /// These timings with another keep-alive interval.
    #[must_use]
    pub const fn with_keep_alive_interval(mut self, interval: Duration) -> Self {
        self.keep_alive_interval = interval;
        self
    }

    /// These timings with another timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// These timings with another startup burst.
    #[must_use]
    pub const fn with_startup_burst(mut self, burst: u8) -> Self {
        self.startup_burst = burst;
        self
    }

    fn check(&self) -> Result<()> {
        if self.keep_alive_interval < KEEP_ALIVE_INTERVAL_MIN
            || self.keep_alive_interval > KEEP_ALIVE_INTERVAL_MAX
        {
            return Err(InvalidField::new(
                "keep_alive_interval",
                "must lie between 1 and 10 seconds (§5.6.2)",
            )
            .into());
        }
        if !(STARTUP_BURST_MIN..=STARTUP_BURST_MAX).contains(&self.startup_burst) {
            return Err(LimitExceeded::new(
                "startup_burst",
                u64::from(STARTUP_BURST_MAX),
                u64::from(self.startup_burst),
            )
            .into());
        }
        Ok(())
    }
}

/// PSK settings of a tunnel (§7).
#[cfg(feature = "psk")]
#[derive(Clone)]
pub struct PskConfig {
    passphrase: Passphrase,
    nonce: Nonce,
    key_length: PskKeyLength,
}

#[cfg(feature = "psk")]
impl PskConfig {
    /// Encrypt with a key of `key_length` derived from `passphrase` and
    /// `nonce`. The nonce is the caller's random, non-zero value (§7.2).
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) for a zero nonce.
    pub fn new(passphrase: Passphrase, nonce: Nonce, key_length: PskKeyLength) -> Result<Self> {
        check_nonce(nonce)?;
        Ok(Self {
            passphrase,
            nonce,
            key_length,
        })
    }
}

#[cfg(feature = "psk")]
impl core::fmt::Debug for PskConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PskConfig")
            .field("nonce", &self.nonce)
            .field("key_length", &self.key_length)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "psk")]
fn check_nonce(nonce: Nonce) -> Result<()> {
    if nonce.get() == 0 {
        return Err(InvalidField::new("psk_nonce", "must be non-zero (§7.2)").into());
    }
    Ok(())
}

/// A tunnel endpoint's configuration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TunnelConfig {
    /// Client or server.
    pub role: Role,
    /// This device's identifier in its keep-alives.
    pub mac: MacAddress,
    /// The capabilities its keep-alives announce.
    pub capabilities: Capabilities,
    /// Keep-alive interval, timeout and startup burst.
    pub timings: TunnelTimings,
    /// The first GRE Sequence Number sent.
    pub initial_sequence: TunnelSeq,
    /// Pre-Shared Key encryption, when used.
    #[cfg(feature = "psk")]
    pub psk: Option<PskConfig>,
}

impl TunnelConfig {
    /// A configuration announcing Reduced Overhead support (`V`) and no
    /// other capability, sequence numbers from 0.
    #[must_use]
    pub fn new(role: Role, mac: MacAddress, timings: TunnelTimings) -> Self {
        let capabilities = Capabilities {
            reduced_overhead: true,
            ..Capabilities::default()
        };
        Self {
            role,
            mac,
            capabilities,
            timings,
            initial_sequence: TunnelSeq::new(0),
            #[cfg(feature = "psk")]
            psk: None,
        }
    }

    /// This configuration announcing `capabilities`.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// This configuration starting its sequence numbers at `seq`.
    #[must_use]
    pub fn with_initial_sequence(mut self, seq: TunnelSeq) -> Self {
        self.initial_sequence = seq;
        self
    }

    /// This configuration encrypting with `psk`.
    #[cfg(feature = "psk")]
    #[must_use]
    pub fn with_psk(mut self, psk: PskConfig) -> Self {
        self.psk = Some(psk);
        self
    }
}

/// Something the tunnel reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TunnelEvent {
    /// A Reduced Overhead datagram arrived (§5.4): its UDP payload, to be
    /// processed as if received on `destination_port` from `source_port`.
    Datagram {
        /// The UDP source port.
        source_port: u16,
        /// The UDP destination port.
        destination_port: u16,
        /// The UDP payload.
        payload: Vec<u8>,
    },
    /// A full IP datagram arrived (§5.3.1); not processed further here.
    FullDatagram(Vec<u8>),
    /// A keep-alive arrived.
    KeepAlive {
        /// The remote device's identifier.
        mac: MacAddress,
        /// Its capabilities and message flags.
        capabilities: Capabilities,
        /// Its JSON text, empty when none.
        json: String,
    },
    /// The remote endpoint announced its next PSK nonce (§7.6).
    FutureNonce(Nonce),
    /// A packet was discarded (§5.1): counted as tunnel traffic, not used.
    Discarded {
        /// Its GRE Protocol Type.
        protocol_type: ProtocolType,
        /// Why.
        reason: DiscardReason,
    },
    /// The tunnel came up: the remote endpoint was heard.
    Up,
    /// The tunnel was disconnected (§5.6.5).
    Disconnected,
    /// Nothing was heard for the timeout (§5.6.2).
    TimedOut,
}

/// Why a packet was discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiscardReason {
    /// Its `RV` names a format this edition does not know (§5.1).
    UnknownVersion,
    /// A Protocol Type, VSF type or subtype this endpoint does not process.
    Unsupported,
    /// Encrypted, and this endpoint has no PSK configured.
    Encrypted,
    /// In the clear on a PSK tunnel, and not a Future Nonce message.
    NotEncrypted,
    /// Malformed.
    Malformed,
}

impl DiscardReason {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnknownVersion => "unknown RIST version",
            Self::Unsupported => "unsupported",
            Self::Encrypted => "encrypted",
            Self::NotEncrypted => "not encrypted",
            Self::Malformed => "malformed",
        }
    }
}

broadcast_core::impl_spec_display!(DiscardReason);

/// One end of a RIST Main Profile tunnel.
#[derive(Debug)]
pub struct Tunnel {
    config: TunnelConfig,
    state: TunnelState,
    next_seq: TunnelSeq,
    wrapped: bool,
    last_heard: Option<Instant>,
    next_keep_alive: Option<Instant>,
    outgoing: VecDeque<Vec<u8>>,
    events: VecDeque<TunnelEvent>,
    #[cfg(feature = "psk")]
    cipher: Option<PskCipher>,
}

impl Tunnel {
    /// An idle endpoint.
    ///
    /// # Errors
    /// Timings outside §5.6.2's ranges.
    pub fn new(config: TunnelConfig) -> Result<Self> {
        config.timings.check()?;
        Ok(Self {
            #[cfg(feature = "psk")]
            cipher: config
                .psk
                .as_ref()
                .map(|p| PskCipher::new(p.passphrase.clone())),
            next_seq: config.initial_sequence,
            config,
            state: TunnelState::Idle,
            wrapped: false,
            last_heard: None,
            next_keep_alive: None,
            outgoing: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    /// The current state.
    #[must_use]
    pub fn state(&self) -> TunnelState {
        self.state
    }

    /// Start the tunnel. A client sends its startup burst of keep-alives
    /// (§5.6.2); a server waits to hear from the client.
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn start(&mut self, now: Instant) -> Result<()> {
        if self.config.role == Role::Client && self.state == TunnelState::Idle {
            self.state = TunnelState::Connecting;
            self.last_heard = Some(now);
            for _ in 0..self.config.timings.startup_burst {
                self.queue_keep_alive(false)?;
            }
            self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
        }
        Ok(())
    }

    /// Send one UDP datagram through the tunnel in Reduced Overhead Mode.
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) when the tunnel is not sending (idle, closed
    /// or timed out), or when a PSK tunnel's sequence number has wrapped
    /// under the same nonce (§7.2: call `rekey` first).
    pub fn send_datagram(
        &mut self,
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
    ) -> Result<()> {
        if !self.state.sends() {
            return Err(InvalidField::new("tunnel", "not sending in this state").into());
        }
        self.queue(VsfPacket::ReducedOverhead(ReducedOverhead {
            source_port,
            destination_port,
            payload,
        }))
    }

    /// Ask the remote endpoint to disconnect (§5.6.5).
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn disconnect(&mut self) -> Result<()> {
        if self.state.sends() {
            self.queue_keep_alive(true)?;
            self.state = TunnelState::Disconnecting;
        }
        Ok(())
    }

    /// Switch to a new nonce (§7.2: required before the sequence number
    /// wraps; also on a passphrase change, §7.4).
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) for a zero nonce or a tunnel without PSK.
    #[cfg(feature = "psk")]
    pub fn rekey(&mut self, nonce: Nonce) -> Result<()> {
        check_nonce(nonce)?;
        let psk = self
            .config
            .psk
            .as_mut()
            .ok_or(InvalidField::new("psk", "this tunnel has no PSK"))?;
        psk.nonce = nonce;
        self.wrapped = false;
        Ok(())
    }

    /// Announce the nonce this endpoint will use next (§7.6), in the clear.
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn announce_nonce(&mut self, nonce: Nonce) -> Result<()> {
        if !self.state.sends() {
            return Err(InvalidField::new("tunnel", "not sending in this state").into());
        }
        let payload = VsfPacket::FutureNonce(FutureNonce { nonce }).try_to_bytes()?;
        let mut wire = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT).try_to_bytes()?;
        wire.extend_from_slice(&payload);
        self.outgoing.push_back(wire);
        Ok(())
    }

    /// The next datagram to send to the remote endpoint.
    pub fn poll(&mut self) -> Option<Vec<u8>> {
        self.outgoing.pop_front()
    }

    /// The next thing to report.
    pub fn next_event(&mut self) -> Option<TunnelEvent> {
        self.events.pop_front()
    }

    /// When [`on_deadline`](Self::on_deadline) is next due.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.state.sends() {
            return None;
        }
        let timeout = self
            .last_heard
            .and_then(|t| t.checked_add(self.config.timings.timeout));
        match (self.next_keep_alive, timeout) {
            (Some(a), Some(b)) => Some(if a < b { a } else { b }),
            (a, b) => a.or(b),
        }
    }

    /// Run the timers due at `now`: the timeout, then the keep-alive.
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn on_deadline(&mut self, now: Instant) -> Result<()> {
        if !self.state.sends() {
            return Ok(());
        }
        let timed_out = self
            .last_heard
            .and_then(|t| t.checked_add(self.config.timings.timeout))
            .is_some_and(|deadline| now >= deadline);
        if timed_out {
            self.state = TunnelState::TimedOut;
            self.next_keep_alive = None;
            self.events.push_back(TunnelEvent::TimedOut);
            return Ok(());
        }
        if self.next_keep_alive.is_some_and(|due| now >= due) {
            self.queue_keep_alive(self.state == TunnelState::Disconnecting)?;
            self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
        }
        Ok(())
    }

    /// Process one datagram received from the remote endpoint.
    ///
    /// A packet that cannot be used is reported as
    /// [`TunnelEvent::Discarded`] and still counts as tunnel traffic (§5.1);
    /// only a datagram that is not a GRE packet at all is an error.
    ///
    /// # Errors
    /// The datagram is not a GRE packet of version 0.
    pub fn on_datagram(&mut self, datagram: &[u8], now: Instant) -> Result<()> {
        let packet = GrePacket::parse(datagram)?;
        if matches!(self.state, TunnelState::Closed | TunnelState::TimedOut) {
            return Ok(());
        }
        self.heard(now)?;
        let protocol_type = packet.header.protocol_type;
        if !packet.header.rist_version.is_processable() {
            self.discard(protocol_type, DiscardReason::UnknownVersion);
            return Ok(());
        }
        let Some(clear) = self.clear_payload(&packet) else {
            return Ok(());
        };
        match TunnelPayload::parse_for(protocol_type, &clear) {
            Ok(payload) => self.on_payload(&payload),
            Err(_) => {
                self.discard(protocol_type, DiscardReason::Malformed);
                Ok(())
            }
        }
    }

    fn heard(&mut self, now: Instant) -> Result<()> {
        self.last_heard = Some(now);
        match self.state {
            TunnelState::Idle => {
                self.state = TunnelState::Up;
                self.events.push_back(TunnelEvent::Up);
                self.queue_keep_alive(false)?;
                self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
            }
            TunnelState::Connecting => {
                self.state = TunnelState::Up;
                self.events.push_back(TunnelEvent::Up);
            }
            _ => {}
        }
        Ok(())
    }

    fn discard(&mut self, protocol_type: ProtocolType, reason: DiscardReason) {
        self.events.push_back(TunnelEvent::Discarded {
            protocol_type,
            reason,
        });
    }

    #[cfg(feature = "psk")]
    fn clear_payload(&mut self, packet: &GrePacket<'_>) -> Option<Vec<u8>> {
        let protocol_type = packet.header.protocol_type;
        match (&mut self.cipher, packet.header.nonce) {
            (Some(cipher), Some(_)) => {
                let configured = self.config.psk.as_ref().map(|p| p.key_length)?;
                match cipher.decrypt(packet, configured) {
                    Ok(clear) => Some(clear),
                    Err(_) => {
                        self.discard(protocol_type, DiscardReason::Malformed);
                        None
                    }
                }
            }
            (Some(_), None) => {
                let announcement = TunnelPayload::parse_for(protocol_type, packet.body)
                    .is_ok_and(|p| matches!(p, TunnelPayload::Vsf(VsfPacket::FutureNonce(_))));
                if announcement {
                    Some(packet.body.to_vec())
                } else {
                    self.discard(protocol_type, DiscardReason::NotEncrypted);
                    None
                }
            }
            (None, Some(_)) => {
                self.discard(protocol_type, DiscardReason::Encrypted);
                None
            }
            (None, None) => Some(packet.body.to_vec()),
        }
    }

    #[cfg(not(feature = "psk"))]
    fn clear_payload(&mut self, packet: &GrePacket<'_>) -> Option<Vec<u8>> {
        if packet.header.nonce.is_some() {
            self.discard(packet.header.protocol_type, DiscardReason::Encrypted);
            return None;
        }
        Some(packet.body.to_vec())
    }

    fn on_payload(&mut self, payload: &TunnelPayload<'_>) -> Result<()> {
        if let Some(datagram) = payload.reduced_overhead() {
            self.events.push_back(TunnelEvent::Datagram {
                source_port: datagram.source_port,
                destination_port: datagram.destination_port,
                payload: datagram.payload.to_vec(),
            });
            return Ok(());
        }
        if let Some(keep_alive) = payload.keep_alive() {
            return self.on_keep_alive(keep_alive);
        }
        match payload {
            TunnelPayload::FullDatagram(packet) => {
                self.events
                    .push_back(TunnelEvent::FullDatagram(packet.to_vec()));
            }
            TunnelPayload::Vsf(VsfPacket::FutureNonce(n)) => {
                #[cfg(feature = "psk")]
                if let Some(cipher) = &mut self.cipher {
                    let length = self
                        .config
                        .psk
                        .as_ref()
                        .map_or_else(PskKeyLength::default, |p| p.key_length);
                    cipher.prepare(n.nonce, length);
                }
                self.events.push_back(TunnelEvent::FutureNonce(n.nonce));
            }
            other => self.discard(other.protocol_type(), DiscardReason::Unsupported),
        }
        Ok(())
    }

    fn on_keep_alive(&mut self, keep_alive: &KeepAlive<'_>) -> Result<()> {
        self.events.push_back(TunnelEvent::KeepAlive {
            mac: keep_alive.mac,
            capabilities: keep_alive.capabilities,
            json: keep_alive.json.to_string(),
        });
        if !keep_alive.capabilities.disconnect {
            return Ok(());
        }
        if self.state != TunnelState::Disconnecting {
            for _ in 0..DISCONNECT_ACKS {
                self.queue_keep_alive(true)?;
            }
        }
        self.state = TunnelState::Closed;
        self.next_keep_alive = None;
        self.events.push_back(TunnelEvent::Disconnected);
        Ok(())
    }

    fn queue_keep_alive(&mut self, disconnect: bool) -> Result<()> {
        let mut capabilities = self.config.capabilities;
        capabilities.disconnect = disconnect;
        self.queue(VsfPacket::KeepAlive(KeepAlive {
            mac: self.config.mac,
            capabilities,
            json: "",
        }))
    }

    fn queue(&mut self, message: VsfPacket<'_>) -> Result<()> {
        if self.wrapped {
            return Err(InvalidField::new(
                "gre_sequence",
                "wrapped under one nonce: a new nonce is required (§7.2)",
            )
            .into());
        }
        let header =
            GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT).with_sequence(self.next_seq);
        let mut payload = message.try_to_bytes()?;
        let header = self.protect(header, &mut payload)?;
        let mut wire = header.try_to_bytes()?;
        wire.extend_from_slice(&payload);
        self.outgoing.push_back(wire);
        let (next, overflowed) = self.next_seq.get().overflowing_add(1);
        self.next_seq = TunnelSeq::new(next);
        self.wrapped = overflowed && self.encrypts();
        Ok(())
    }

    #[cfg(feature = "psk")]
    fn encrypts(&self) -> bool {
        self.cipher.is_some()
    }

    #[cfg(not(feature = "psk"))]
    fn encrypts(&self) -> bool {
        false
    }

    #[cfg(feature = "psk")]
    fn protect(&mut self, header: GreHeader, payload: &mut [u8]) -> Result<GreHeader> {
        let (Some(cipher), Some(psk)) = (&mut self.cipher, &self.config.psk) else {
            return Ok(header);
        };
        let header = header.with_nonce(psk.nonce, psk.key_length);
        cipher.encrypt(&header, payload)?;
        Ok(header)
    }

    #[cfg(not(feature = "psk"))]
    fn protect(&mut self, header: GreHeader, _payload: &mut [u8]) -> Result<GreHeader> {
        Ok(header)
    }
}
