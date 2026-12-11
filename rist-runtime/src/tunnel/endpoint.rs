//! A sans-IO RIST Main Profile tunnel endpoint (VSF TR-06-2:2024 §5.1,
//! §5.3.2, §5.4, §5.6.2, §5.6.5, §7): it wraps the caller's UDP datagrams in
//! Reduced Overhead packets on the VSF EtherType, sends keep-alives on the
//! caller's interval, declares the tunnel down after the caller's timeout,
//! handles a Disconnect, and with the `psk` feature encrypts and decrypts
//! every payload.
//!
//! Nothing here opens a socket or reads a clock: the caller passes each
//! received datagram to [`Tunnel::on_datagram`], sends what [`Tunnel::poll`]
//! returns to the remote endpoint, reads [`Tunnel::next_event`], and calls
//! [`Tunnel::on_deadline`] at [`Tunnel::next_deadline`].
//!
//! Every packet sent carries a GRE Sequence Number (§5.1 requires one in PSK
//! mode and recommends one for multi-path operation, §5.5); its first value
//! is the caller's and it never restarts within one endpoint. A packet
//! received in a legacy encapsulation (§10) is accepted; this endpoint sends
//! only the VSF EtherType with `RV = 010`. Received full datagrams are
//! surfaced, never routed (§5.4: processing is off unless the user enables
//! it). A header with any of RFC 2784's bits 1, 4 or 5 set is discarded
//! (RFC 2784 §2.5, which §5.1 applies to Reserved0). The JSON IP-address
//! negotiation of §5.6.4 and the Reconnect exchange of §5.6.6 that restarts
//! it are not performed; a keep-alive's JSON text and flags are reported as
//! received, and this endpoint never sends `T = 1`.
//!
//! # PSK
//!
//! §7 encrypts without authenticating (the note closing §7.3); the
//! `psk` module says what that can and cannot protect. Two
//! things hold here whatever arrives and whatever the caller does:
//!
//! - **No key stream is used twice.** §7.2: a new nonce "shall be generated
//!   … at least every time the sequence counter … wraps to zero. This
//!   ensures that the same IV + Key combination is never reused." A PSK
//!   endpoint keeps its key and its sequence counter as one value, drops
//!   the key in the step that wraps the counter, and installs a key only
//!   for a nonce it has never drawn before from the caller's `NonceSource`
//!   (on construction, on [`Tunnel::restart`], on every rotation and at the
//!   wrap; never zero, never the peer's, keeping the §7.4 `B` bit). If no
//!   such nonce can be drawn at the wrap, every send is refused with
//!   [`Error::RekeyRequired`](crate::Error::RekeyRequired), the keep-alives
//!   of [`Tunnel::on_deadline`] included, and
//!   `TunnelEvent::RekeyRequired` is reported, until a draw succeeds. The
//!   sequence number never restarts within one endpoint, and its first
//!   value is drawn too unless the configuration gives one.
//! - **A packet from a party without the passphrase changes nothing**,
//!   short of guessing a verified payload, and every guess costs a unit of
//!   the derivation budget (under 3 in 2^32 each). A received packet acts
//!   on the tunnel only by the standing of the key that decrypted it
//!   (`PskDecryptor`): under an adopted key it is processed, and keeps the
//!   tunnel alive (§5.1); under a proven key (a key on trial with three
//!   verified packets in a row, none under the adopted key between them,
//!   or the key adopted before the current one) it is processed the same
//!   way, but a Disconnect is not honoured (§5.6.5 lets a receiver not act
//!   on one) until the key is adopted; under a newer key on trial a
//!   verified Reduced Overhead datagram is delivered and
//!   keeps an established tunnel alive, and any other verified message is
//!   discarded as `KeyOnTrial`; anything else is discarded and does not
//!   count as tunnel traffic. With no key adopted the first verified
//!   packet adopts its key and brings the tunnel up (§5.6.2). A keep-alive
//!   in the legacy encapsulation is honoured only when it carries the MAC
//!   address the peer's keep-alives have carried. A Future Nonce
//!   Announcement, which §7.6 sends in the clear, only prepares a key.
//!
//! §7.6 has an announced nonce come into use no sooner than one second
//! after its announcement, and no different value announced before it does:
//! `Tunnel::rekey` refuses earlier, and the rotation at the wrap draws a
//! fresh nonce rather than use an announcement younger than a second by
//! the latest time the endpoint has been told. A received packet under a
//! nonce the endpoint itself has drawn (a reflection, or a peer drawing the
//! same value) is discarded.
//!
//! §7.3 notes the key derivation is CPU-intensive and lets a receiver limit
//! how often it processes a nonce change; the derivations received packets
//! and announcements may cost are bounded, apart, by the caller's
//! `PskLimits`.

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::error::InvalidField;
use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Serialize};

use super::gre::{GreHeader, GrePacket, ProtocolType, RistVersion, TunnelSeq};
use super::keep_alive::{Capabilities, KeepAlive, MacAddress};
use super::payload::{ReducedOverhead, TunnelPayload, VsfPacket};
use crate::error::Result;
#[cfg(feature = "psk")]
use {
    super::gre::{Nonce, PassphraseSlot, PskKeyLength},
    super::payload::FutureNonce,
    super::psk::{
        KeyStanding, Passphrase, PskDecryptor, PskHeaderError, PskRefusal, SendKeys, psk_words,
    },
    alloc::boxed::Box,
};

#[cfg(feature = "psk")]
pub use super::psk::{ANNOUNCE_LEAD, NonceSource, PskLimits};

/// Shortest keep-alive interval §5.6.2 allows (1 s).
pub const KEEP_ALIVE_INTERVAL_MIN: Duration = Duration::from_secs(1);
/// Longest keep-alive interval §5.6.2 allows (10 s).
pub const KEEP_ALIVE_INTERVAL_MAX: Duration = Duration::from_secs(10);
/// The tunnel timeout §5.6.2 recommends ("should be 60 seconds").
pub const TUNNEL_TIMEOUT: Duration = Duration::from_secs(60);
/// Fewest back-to-back keep-alives a client sends at startup (§5.6.2).
pub const STARTUP_BURST_MIN: u8 = 3;
/// Most back-to-back keep-alives a client sends at startup (§5.6.2).
pub const STARTUP_BURST_MAX: u8 = 10;
/// Keep-alives with `D = 1` sent to acknowledge a Disconnect (§5.6.5: "up
/// to 3").
pub const DISCONNECT_ACKS: u8 = 3;

/// Embedded: a keep-alive every 5 s, half the §5.6.2 maximum, to spare a
/// metered or battery link. No run-time cost: a timing.
const KEEP_ALIVE_INTERVAL_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: a keep-alive every 2 s.
const KEEP_ALIVE_INTERVAL_DEVICE: Duration = Duration::from_secs(2);
/// Server: a keep-alive every second, the §5.6.2 minimum.
const KEEP_ALIVE_INTERVAL_SERVER: Duration = Duration::from_secs(1);
/// Headend: a keep-alive every second, the §5.6.2 minimum.
const KEEP_ALIVE_INTERVAL_HEADEND: Duration = Duration::from_secs(1);
/// Disconnect messages an endpoint sends before it closes without an
/// acknowledgement, on every profile: as many as §5.6.5 has the peer send
/// back ("up to 3"). A count, not a memory size.
const DISCONNECT_ATTEMPTS: u8 = DISCONNECT_ACKS;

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
    /// Disconnected; nothing more is sent until [`Tunnel::restart`].
    Closed,
    /// Nothing heard for the timeout (§5.6.2); nothing more is sent until
    /// [`Tunnel::restart`].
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

    const fn carries_traffic(self) -> bool {
        matches!(self, Self::Connecting | Self::Up)
    }

    const fn ended(self) -> bool {
        matches!(self, Self::Closed | Self::TimedOut)
    }
}

broadcast_core::impl_spec_display!(TunnelState);

/// The tunnel's timings (§5.6.2, §5.6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TunnelTimings {
    /// Period between keep-alives, 1 to 10 s (§5.6.2).
    pub keep_alive_interval: Duration,
    /// How long without traffic before the tunnel is down; longer than the
    /// keep-alive interval.
    pub timeout: Duration,
    /// Keep-alives a client sends back to back at startup, 3 to 10.
    pub startup_burst: u8,
    /// Disconnect messages sent, one per interval, before closing without
    /// an acknowledgement (§5.6.5: the peer may ignore them); at least 1.
    pub disconnect_attempts: u8,
}

impl TunnelTimings {
    /// The preset of `profile`. The timeout (60 s) is §5.6.2's
    /// recommendation and the burst (3) its minimum on every profile; the
    /// keep-alive interval is a choice inside §5.6.2's 1 to 10 s, longer on
    /// the smaller profiles; the disconnect attempts (3) match the "up to 3"
    /// acknowledgements of §5.6.5.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            keep_alive_interval: profile.select(
                KEEP_ALIVE_INTERVAL_EMBEDDED,
                KEEP_ALIVE_INTERVAL_DEVICE,
                KEEP_ALIVE_INTERVAL_SERVER,
                KEEP_ALIVE_INTERVAL_HEADEND,
            ),
            timeout: TUNNEL_TIMEOUT,
            startup_burst: STARTUP_BURST_MIN,
            disconnect_attempts: DISCONNECT_ATTEMPTS,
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

    /// These timings with another number of disconnect attempts.
    #[must_use]
    pub const fn with_disconnect_attempts(mut self, attempts: u8) -> Self {
        self.disconnect_attempts = attempts;
        self
    }

    fn check(&self) -> Result<()> {
        let refuse = |field, reason| Err(InvalidField::new(field, reason).into());
        if self.keep_alive_interval < KEEP_ALIVE_INTERVAL_MIN
            || self.keep_alive_interval > KEEP_ALIVE_INTERVAL_MAX
        {
            return refuse(
                "keep_alive_interval",
                "must lie between 1 and 10 seconds (§5.6.2)",
            );
        }
        if self.timeout <= self.keep_alive_interval {
            return refuse("timeout", "must be longer than the keep-alive interval");
        }
        if !(STARTUP_BURST_MIN..=STARTUP_BURST_MAX).contains(&self.startup_burst) {
            return refuse("startup_burst", "must lie between 3 and 10 (§5.6.2)");
        }
        if self.disconnect_attempts == 0 {
            return refuse("disconnect_attempts", "must be at least 1");
        }
        Ok(())
    }
}

/// PSK settings of a tunnel (§7). It holds no nonce: those come from the
/// endpoint's `NonceSource`.
#[cfg(feature = "psk")]
#[derive(Clone)]
pub struct PskConfig {
    passphrase: Passphrase,
    key_length: PskKeyLength,
    limits: PskLimits,
}

#[cfg(feature = "psk")]
impl PskConfig {
    /// Encrypt with keys of `key_length` derived from `passphrase`, within
    /// `limits`.
    #[must_use]
    pub fn new(passphrase: Passphrase, key_length: PskKeyLength, limits: PskLimits) -> Self {
        Self {
            passphrase,
            key_length,
            limits,
        }
    }
}

#[cfg(feature = "psk")]
impl core::fmt::Debug for PskConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PskConfig")
            .field("key_length", &self.key_length)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// A tunnel endpoint's configuration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TunnelConfig {
    /// Client or server.
    pub role: Role,
    /// This device's identifier in its keep-alives.
    pub mac: MacAddress,
    /// The capabilities its keep-alives announce; the message flags `D` and
    /// `T` are the endpoint's own and are ignored here.
    pub capabilities: Capabilities,
    /// Keep-alive interval, timeout, startup burst, disconnect attempts.
    pub timings: TunnelTimings,
    /// The first GRE Sequence Number sent. `None`: 0 on a clear tunnel; on
    /// a PSK tunnel a value drawn from the nonce source, so that two
    /// sessions sharing a passphrase that happen to draw the same nonce
    /// (§7.2 gives it 32 bits) overlap in fewer counter blocks.
    pub initial_sequence: Option<TunnelSeq>,
}

impl TunnelConfig {
    /// A configuration announcing Reduced Overhead support (`V`) and no
    /// other capability, with no first sequence number given.
    #[must_use]
    pub fn new(role: Role, mac: MacAddress, timings: TunnelTimings) -> Self {
        Self {
            role,
            mac,
            capabilities: Capabilities {
                reduced_overhead: true,
                ..Capabilities::default()
            },
            timings,
            initial_sequence: None,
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
        self.initial_sequence = Some(seq);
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
    /// A Future Nonce Announcement arrived (§7.6) and the key of its nonce
    /// is held ahead. The message is in the clear (Figure 13) and nothing
    /// verifies it: anyone can have sent it.
    #[cfg(feature = "psk")]
    FutureNonceUnverified(Nonce),
    /// The PSK sequence number wrapped and no fresh nonce could be drawn
    /// (§7.2): nothing is sent until a draw succeeds, on the next send or
    /// [`Tunnel::rekey`]. Reported once per wrap.
    #[cfg(feature = "psk")]
    RekeyRequired,
    /// A packet was discarded (§5.1). On a clear tunnel it still counts as
    /// tunnel traffic once the tunnel is up; on a PSK tunnel only when an
    /// adopted key decrypted it.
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
    /// RFC 2784 bit 1, 4 or 5 is set (RFC 2784 §2.5).
    ReservedBits,
    /// A Protocol Type, VSF type or subtype this endpoint does not process.
    Unsupported,
    /// Encrypted, and this endpoint has no PSK configured.
    Encrypted,
    /// In the clear on a PSK tunnel, and not a Future Nonce message.
    NotEncrypted,
    /// Encrypted under a zero nonce (§7.2: PSK is on only for a non-zero
    /// Key).
    ZeroNonce,
    /// Encrypted with the insecure TR-06-2:2020 IV layout (`RV = 000`),
    /// which §7.2 asks to be reported to the operator.
    InsecureIvLayout,
    /// Encrypted under a nonce this endpoint has drawn for itself.
    OwnNonce,
    /// A new nonce over the caller's `PskLimits` derivation budget.
    DerivationBudget,
    /// Decrypted to nothing that shows its sender holds the passphrase:
    /// under a key not adopted, or a legacy keep-alive that does not carry
    /// the peer's MAC address.
    Unverified,
    /// A message not acted on because of its key: a verified message other
    /// than a datagram under a key on trial that is not yet proven, or a
    /// Disconnect under any key but the adopted one (§5.6.5 lets a
    /// receiver not act on it).
    KeyOnTrial,
    /// A Future Nonce Announcement not acted on: received before any key
    /// was adopted, or naming a zero nonce or one of this endpoint's own.
    AnnouncementIgnored,
    /// Malformed.
    Malformed,
}

impl DiscardReason {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnknownVersion => "unknown RIST version",
            Self::ReservedBits => "reserved bits set",
            Self::Unsupported => "unsupported",
            Self::Encrypted => "encrypted",
            Self::NotEncrypted => "not encrypted",
            Self::ZeroNonce => "zero nonce",
            Self::InsecureIvLayout => "insecure IV layout",
            Self::OwnNonce => "own nonce",
            Self::DerivationBudget => "derivation budget",
            Self::Unverified => "unverified",
            Self::KeyOnTrial => "key on trial",
            Self::AnnouncementIgnored => "announcement ignored",
            Self::Malformed => "malformed",
        }
    }
}

broadcast_core::impl_spec_display!(DiscardReason);

#[cfg(feature = "psk")]
#[derive(Debug)]
struct PskState {
    tx: SendKeys,
    rx: PskDecryptor,
    rekey_reported: bool,
}

/// What let a received packet in, which decides what it may do.
enum Standing {
    /// A clear tunnel: every packet is the peer's.
    Clear,
    /// Decrypted by an adopted key; whether the payload itself is verified.
    #[cfg(feature = "psk")]
    Adopted { verified: bool },
    /// Decrypted by a proven key that is not the adopted one: as adopted,
    /// but its Disconnect is not honoured (§5.6.5).
    #[cfg(feature = "psk")]
    Proven { verified: bool },
    /// Decrypted, and verified, by a key on trial that is not yet proven.
    #[cfg(feature = "psk")]
    Trial,
    /// A Future Nonce Announcement in the clear on a PSK tunnel.
    #[cfg(feature = "psk")]
    Announcement,
}

/// One end of a RIST Main Profile tunnel.
#[derive(Debug)]
pub struct Tunnel {
    config: TunnelConfig,
    state: TunnelState,
    next_seq: TunnelSeq,
    last_heard: Option<Instant>,
    next_keep_alive: Option<Instant>,
    disconnects_sent: u8,
    outgoing: VecDeque<Vec<u8>>,
    events: VecDeque<TunnelEvent>,
    clock: Option<Instant>,
    #[cfg(feature = "psk")]
    psk: Option<PskState>,
}

fn not_sending() -> crate::Error {
    InvalidField::new("tunnel", "not sending in this state").into()
}

impl Tunnel {
    /// An idle endpoint in the clear.
    ///
    /// # Errors
    /// Timings outside §5.6.2's ranges.
    pub fn new(config: TunnelConfig) -> Result<Self> {
        config.timings.check()?;
        Ok(Self {
            next_seq: config.initial_sequence.unwrap_or(TunnelSeq::new(0)),
            config,
            state: TunnelState::Idle,
            last_heard: None,
            next_keep_alive: None,
            disconnects_sent: 0,
            outgoing: VecDeque::new(),
            events: VecDeque::new(),
            clock: None,
            #[cfg(feature = "psk")]
            psk: None,
        })
    }

    /// An idle endpoint encrypting under `psk`, drawing its first nonce
    /// (and, unless the configuration gives one, its first sequence number)
    /// from `nonces` now and every later nonce from it too.
    ///
    /// # Errors
    /// As [`new`](Self::new); a zero count or window in the `PskLimits`; or
    /// the source gave no usable nonce.
    #[cfg(feature = "psk")]
    pub fn with_psk(
        config: TunnelConfig,
        psk: PskConfig,
        nonces: Box<dyn NonceSource + Send>,
    ) -> Result<Self> {
        let mut tunnel = Self::new(config)?;
        let rx = PskDecryptor::new(psk.passphrase.clone(), psk.limits)?;
        let tx = SendKeys::new(
            psk.passphrase,
            psk.key_length,
            psk.limits.nonce_draws,
            nonces,
            tunnel.config.initial_sequence,
            &rx,
        )?;
        tunnel.psk = Some(PskState {
            tx,
            rx,
            rekey_reported: false,
        });
        Ok(tunnel)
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
    /// As [`send_datagram`](Self::send_datagram). The client is then
    /// `Connecting` with whatever part of the burst was queued before the
    /// error; its keep-alive timer goes on.
    pub fn start(&mut self, now: Instant) -> Result<()> {
        self.tick(now);
        if self.config.role == Role::Client && self.state == TunnelState::Idle {
            self.state = TunnelState::Connecting;
            self.last_heard = Some(now);
            self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
            for _ in 0..self.config.timings.startup_burst {
                self.queue_keep_alive(false)?;
            }
        }
        Ok(())
    }

    /// Start a new session after a disconnect or a timeout: back to idle
    /// (then [`start`](Self::start)), with a fresh PSK nonce and the
    /// sequence numbers continuing, and with no receive key adopted: the
    /// peer is verified again.
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) while the tunnel
    /// is still running, or when the nonce source fails; the tunnel is then
    /// unchanged.
    pub fn restart(&mut self) -> Result<()> {
        if !self.state.ended() {
            return Err(InvalidField::new("tunnel", "restart only an ended tunnel").into());
        }
        #[cfg(feature = "psk")]
        if let Some(psk) = &mut self.psk {
            psk.tx.renew(&psk.rx)?;
            psk.rx.end_session();
        }
        self.state = TunnelState::Idle;
        self.last_heard = None;
        self.next_keep_alive = None;
        self.disconnects_sent = 0;
        Ok(())
    }

    /// Send one UDP datagram through the tunnel in Reduced Overhead Mode.
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) when the tunnel is
    /// not carrying traffic (idle, disconnecting, closed or timed out);
    /// [`Error::RekeyRequired`](crate::Error::RekeyRequired) when the PSK
    /// sequence number has wrapped and no fresh nonce can be drawn.
    pub fn send_datagram(
        &mut self,
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
    ) -> Result<()> {
        if !self.state.carries_traffic() {
            return Err(not_sending());
        }
        self.queue(VsfPacket::ReducedOverhead(ReducedOverhead {
            source_port,
            destination_port,
            payload,
        }))
    }

    /// Ask the remote endpoint to disconnect (§5.6.5). Without an
    /// acknowledgement the endpoint closes after
    /// [`TunnelTimings::disconnect_attempts`] messages.
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn disconnect(&mut self) -> Result<()> {
        if self.state.carries_traffic() {
            self.state = TunnelState::Disconnecting;
            self.send_disconnect()?;
        }
        Ok(())
    }

    fn send_disconnect(&mut self) -> Result<()> {
        if self.disconnects_sent >= self.config.timings.disconnect_attempts {
            self.close();
            return Ok(());
        }
        self.disconnects_sent += 1;
        self.queue_keep_alive(true)
    }

    fn close(&mut self) {
        self.state = TunnelState::Closed;
        self.next_keep_alive = None;
        self.events.push_back(TunnelEvent::Disconnected);
    }

    /// Switch to a new nonce now (§7.2): the announced one if any, no
    /// sooner than one second after its announcement (§7.6), else a fresh
    /// one from the source.
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) for a tunnel
    /// without PSK, an announced nonce less than a second old, or a failing
    /// source; nothing has changed then.
    #[cfg(feature = "psk")]
    pub fn rekey(&mut self, now: Instant) -> Result<()> {
        self.tick(now);
        let psk = self.psk_mut()?;
        psk.tx.rekey(now, &psk.rx)
    }

    /// Announce the nonce this endpoint will use next (§7.6), in the clear,
    /// and return it. Announcing again before it is in use repeats the same
    /// value.
    ///
    /// # Errors
    /// As [`rekey`](Self::rekey), or the tunnel is not sending.
    #[cfg(feature = "psk")]
    pub fn announce_nonce(&mut self, now: Instant) -> Result<Nonce> {
        self.tick(now);
        if !self.state.sends() {
            return Err(not_sending());
        }
        let psk = self.psk_mut()?;
        let nonce = psk.tx.announce(now, &psk.rx)?;
        let mut wire = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT)
            .with_key_length(psk.tx.key_length())
            .try_to_bytes()?;
        wire.extend_from_slice(&VsfPacket::FutureNonce(FutureNonce { nonce }).try_to_bytes()?);
        self.outgoing.push_back(wire);
        Ok(nonce)
    }

    /// Load `passphrase` into `slot` for sending and receiving (§7.4);
    /// every receive key of that slot is dropped. The slot in use for
    /// sending cannot be replaced: load the other one, then
    /// [`switch_passphrase`](Self::switch_passphrase).
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) for the slot in
    /// use or a tunnel without PSK.
    #[cfg(feature = "psk")]
    pub fn set_passphrase(&mut self, slot: PassphraseSlot, passphrase: Passphrase) -> Result<()> {
        let psk = self.psk_mut()?;
        psk.tx.set_passphrase(slot, passphrase.clone())?;
        psk.rx.set_passphrase(slot, passphrase);
        Ok(())
    }

    /// Send under the other passphrase from now on (§7.4): a new nonce with
    /// the inverted `B` bit.
    ///
    /// # Errors
    /// A tunnel without PSK, or a failing source; nothing has changed then.
    #[cfg(feature = "psk")]
    pub fn switch_passphrase(&mut self) -> Result<()> {
        let psk = self.psk_mut()?;
        psk.tx.switch_slot(&psk.rx)
    }

    /// The nonce this endpoint sends under (the last one, while a rekey is
    /// required).
    #[cfg(feature = "psk")]
    #[must_use]
    pub fn psk_nonce(&self) -> Option<Nonce> {
        self.psk.as_ref().map(|p| p.tx.nonce())
    }

    /// The nonce of the remote endpoint whose key is adopted.
    #[cfg(feature = "psk")]
    #[must_use]
    pub fn peer_nonce(&self) -> Option<Nonce> {
        self.psk.as_ref().and_then(|p| p.rx.adopted())
    }

    /// Key derivations received traffic has cost so far.
    #[cfg(feature = "psk")]
    #[must_use]
    pub fn receive_derivations(&self) -> u64 {
        self.psk.as_ref().map_or(0, |p| p.rx.derivations())
    }

    #[cfg(feature = "psk")]
    fn psk_mut(&mut self) -> Result<&mut PskState> {
        self.psk
            .as_mut()
            .ok_or_else(|| InvalidField::new("psk", "this tunnel has no PSK").into())
    }

    /// Note the latest time the caller has given; it never moves back.
    fn tick(&mut self, now: Instant) {
        if self.clock.is_none_or(|known| now > known) {
            self.clock = Some(now);
        }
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

    /// Run the timers due at `now`: the timeout, then the keep-alive (or the
    /// next Disconnect while disconnecting). The keep-alive timer advances
    /// before anything is sent, so an error is not retried at once.
    ///
    /// # Errors
    /// As [`send_datagram`](Self::send_datagram).
    pub fn on_deadline(&mut self, now: Instant) -> Result<()> {
        self.tick(now);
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
            self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
            if self.state == TunnelState::Disconnecting {
                self.send_disconnect()?;
            } else {
                self.queue_keep_alive(false)?;
            }
        }
        Ok(())
    }

    /// Process one datagram received from the remote endpoint.
    ///
    /// A packet that cannot be used is reported as
    /// [`TunnelEvent::Discarded`]. On a clear tunnel it still counts as
    /// tunnel traffic once the tunnel is up (§5.1); on a PSK tunnel only a
    /// packet an adopted key decrypted does, and a verified one under a key
    /// on trial. Only a datagram that is not a GRE packet of version 0 at
    /// all is an error.
    ///
    /// # Errors
    /// The datagram is not a GRE packet of version 0; or a keep-alive this
    /// packet called for could not be sent
    /// ([`Error::RekeyRequired`](crate::Error::RekeyRequired)).
    pub fn on_datagram(&mut self, datagram: &[u8], now: Instant) -> Result<()> {
        let packet = GrePacket::parse(datagram)?;
        self.tick(now);
        if self.state.ended() {
            return Ok(());
        }
        let protocol_type = packet.header.protocol_type;
        let (clear, standing) = match self.classify(&packet, now) {
            Ok(admitted) => admitted,
            Err(reason) => {
                if !self.is_psk() {
                    self.traffic(now);
                }
                self.discard(protocol_type, reason);
                return Ok(());
            }
        };
        let parsed = TunnelPayload::parse_for(protocol_type, &clear);
        match standing {
            Standing::Clear => self.heard(now)?,
            #[cfg(feature = "psk")]
            Standing::Adopted { verified: true } | Standing::Proven { verified: true } => {
                self.heard(now)?;
            }
            #[cfg(feature = "psk")]
            Standing::Adopted { verified: false }
            | Standing::Proven { verified: false }
            | Standing::Trial => self.traffic(now),
            #[cfg(feature = "psk")]
            Standing::Announcement => {}
        }
        let Ok(payload) = parsed else {
            self.discard(protocol_type, DiscardReason::Malformed);
            return Ok(());
        };
        match standing {
            #[cfg(feature = "psk")]
            Standing::Trial => {
                match payload.reduced_overhead() {
                    Some(datagram) => self.deliver(datagram),
                    None => self.discard(protocol_type, DiscardReason::KeyOnTrial),
                }
                Ok(())
            }
            #[cfg(feature = "psk")]
            Standing::Adopted { verified: false } | Standing::Proven { verified: false }
                if matches!(payload, TunnelPayload::LegacyKeepAlive(_)) =>
            {
                self.discard(protocol_type, DiscardReason::Unverified);
                Ok(())
            }
            #[cfg(feature = "psk")]
            Standing::Proven { .. }
                if payload
                    .keep_alive()
                    .is_some_and(|k| k.capabilities.disconnect) =>
            {
                self.discard(protocol_type, DiscardReason::KeyOnTrial);
                Ok(())
            }
            _ => self.on_payload(&payload, &packet.header, now),
        }
    }

    fn is_psk(&self) -> bool {
        #[cfg(feature = "psk")]
        return self.psk.is_some();
        #[cfg(not(feature = "psk"))]
        false
    }

    /// Traffic that keeps an established tunnel alive (§5.1) but does not
    /// bring an idle one up.
    fn traffic(&mut self, now: Instant) {
        if self.state != TunnelState::Idle {
            self.last_heard = Some(now);
        }
    }

    fn classify(
        &mut self,
        packet: &GrePacket<'_>,
        now: Instant,
    ) -> core::result::Result<(Vec<u8>, Standing), DiscardReason> {
        #[cfg(not(feature = "psk"))]
        let _ = now;
        if !packet.header.rist_version.is_processable() {
            return Err(DiscardReason::UnknownVersion);
        }
        if packet.header.discard_per_rfc2784() {
            return Err(DiscardReason::ReservedBits);
        }
        #[cfg(feature = "psk")]
        if let Some(psk) = &mut self.psk {
            return Self::open(psk, packet, now);
        }
        if packet.header.nonce.is_some() {
            return Err(DiscardReason::Encrypted);
        }
        Ok((packet.body.to_vec(), Standing::Clear))
    }

    #[cfg(feature = "psk")]
    fn open(
        psk: &mut PskState,
        packet: &GrePacket<'_>,
        now: Instant,
    ) -> core::result::Result<(Vec<u8>, Standing), DiscardReason> {
        if packet.header.nonce.is_none() {
            let announcement = TunnelPayload::parse_for(packet.header.protocol_type, packet.body)
                .is_ok_and(|p| matches!(p, TunnelPayload::Vsf(VsfPacket::FutureNonce(_))));
            return if announcement {
                Ok((packet.body.to_vec(), Standing::Announcement))
            } else {
                Err(DiscardReason::NotEncrypted)
            };
        }
        if psk_words(&packet.header).is_ok_and(|(nonce, _)| psk.tx.has_drawn(nonce)) {
            return Err(DiscardReason::OwnNonce);
        }
        let opened = psk.rx.open(packet, now).map_err(|refusal| match refusal {
            PskRefusal::Header(PskHeaderError::InsecureIvLayout) => DiscardReason::InsecureIvLayout,
            PskRefusal::Header(PskHeaderError::ZeroNonce) => DiscardReason::ZeroNonce,
            PskRefusal::DerivationBudget => DiscardReason::DerivationBudget,
            PskRefusal::Unverified => DiscardReason::Unverified,
            _ => DiscardReason::Malformed,
        })?;
        let standing = match opened.standing() {
            KeyStanding::Adopted => Standing::Adopted {
                verified: opened.verified(),
            },
            KeyStanding::Proven => Standing::Proven {
                verified: opened.verified(),
            },
            _ => Standing::Trial,
        };
        Ok((opened.into_clear(), standing))
    }

    fn heard(&mut self, now: Instant) -> Result<()> {
        self.last_heard = Some(now);
        match self.state {
            TunnelState::Idle => {
                self.state = TunnelState::Up;
                self.events.push_back(TunnelEvent::Up);
                self.next_keep_alive = now.checked_add(self.config.timings.keep_alive_interval);
                self.queue_keep_alive(false)?;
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

    fn on_payload(
        &mut self,
        payload: &TunnelPayload<'_>,
        header: &GreHeader,
        now: Instant,
    ) -> Result<()> {
        #[cfg(not(feature = "psk"))]
        let _ = (header, now);
        if let Some(datagram) = payload.reduced_overhead() {
            self.deliver(datagram);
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
            #[cfg(feature = "psk")]
            TunnelPayload::Vsf(VsfPacket::FutureNonce(n)) => {
                self.on_announcement(n.nonce, header, now);
            }
            other => self.discard(other.protocol_type(), DiscardReason::Unsupported),
        }
        Ok(())
    }

    fn deliver(&mut self, datagram: &ReducedOverhead<'_>) {
        self.events.push_back(TunnelEvent::Datagram {
            source_port: datagram.source_port,
            destination_port: datagram.destination_port,
            payload: datagram.payload.to_vec(),
        });
    }

    #[cfg(feature = "psk")]
    fn on_announcement(&mut self, nonce: Nonce, header: &GreHeader, now: Instant) {
        let protocol_type = header.protocol_type;
        let Some(psk) = &mut self.psk else {
            self.discard(protocol_type, DiscardReason::Unsupported);
            return;
        };
        let length = if header.rist_version.signals_key_length() {
            header.key_length
        } else {
            psk.tx.key_length()
        };
        let prepared = if psk.tx.has_drawn(nonce) {
            Err(DiscardReason::AnnouncementIgnored)
        } else {
            psk.rx.prepare(nonce, length, now).map_err(|e| match e {
                PskRefusal::DerivationBudget => DiscardReason::DerivationBudget,
                _ => DiscardReason::AnnouncementIgnored,
            })
        };
        match prepared {
            Ok(()) => self
                .events
                .push_back(TunnelEvent::FutureNonceUnverified(nonce)),
            Err(reason) => self.discard(protocol_type, reason),
        }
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
        self.close();
        Ok(())
    }

    fn queue_keep_alive(&mut self, disconnect: bool) -> Result<()> {
        let capabilities = Capabilities {
            disconnect,
            reconnect: false,
            ..self.config.capabilities
        };
        self.queue(VsfPacket::KeepAlive(KeepAlive {
            mac: self.config.mac,
            capabilities,
            json: "",
        }))
    }

    fn queue(&mut self, message: VsfPacket<'_>) -> Result<()> {
        let mut payload = message.try_to_bytes()?;
        let header = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT);
        let header = self.number(header, &mut payload)?;
        let mut wire = header.try_to_bytes()?;
        wire.extend_from_slice(&payload);
        self.outgoing.push_back(wire);
        Ok(())
    }

    /// Give a packet its sequence number and, on a PSK tunnel, encrypt its
    /// payload under the nonce that goes with that number.
    fn number(&mut self, header: GreHeader, payload: &mut [u8]) -> Result<GreHeader> {
        #[cfg(not(feature = "psk"))]
        let _ = payload;
        #[cfg(feature = "psk")]
        if let Some(psk) = &mut self.psk {
            let sealed = psk.tx.seal(payload, self.clock, &psk.rx);
            let must_rekey = psk.tx.must_rekey();
            if must_rekey && !psk.rekey_reported {
                self.events.push_back(TunnelEvent::RekeyRequired);
            }
            psk.rekey_reported = must_rekey;
            let (nonce, seq) = sealed?;
            return Ok(header
                .with_sequence(seq)
                .with_nonce(nonce, psk.tx.key_length()));
        }
        let header = header.with_sequence(self.next_seq);
        self.next_seq = TunnelSeq::new(self.next_seq.get().wrapping_add(1));
        Ok(header)
    }
}
