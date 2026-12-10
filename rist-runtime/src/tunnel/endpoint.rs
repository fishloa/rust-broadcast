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
//! # PSK nonces
//!
//! §7.2: the sender "shall set the Key field to a random, non-zero nonce",
//! and a new nonce "shall be generated … at least every time the sequence
//! counter … wraps to zero. This ensures that the same IV + Key combination
//! is never reused." The key stream is a function of (passphrase, nonce,
//! sequence number) only, so a nonce is never part of a reusable
//! configuration here: a PSK endpoint draws every nonce from the caller's
//! [`NonceSource`] (a cryptographically secure generator), on construction,
//! on [`Tunnel::restart`], at the sequence wrap and on every rotation, and
//! refuses a zero value or one it has already sent under. §7.4 keeps the
//! passphrase-selecting bit `B` (the nonce's most significant bit) on every
//! rotation; §7.6 has an announced nonce come into use no sooner than one
//! second after its announcement, and no different value announced before
//! it does. A received packet under the endpoint's own nonce (a reflection,
//! or a peer drawing the same value) is discarded.
//!
//! §7.3 notes the key derivation is CPU-intensive and lets a receiver limit
//! how often it processes a nonce change; the derivations a received packet
//! or announcement may cost are bounded by the caller's [`PskLimits`].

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
    super::psk::{Passphrase, Passphrases, PskDecryptor, PskHeaderError, PskKey, psk_words},
    alloc::boxed::Box,
    alloc::collections::BTreeSet,
};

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
/// Shortest time between a Future Nonce Announcement and the nonce's use
/// (§7.6: "no less than one second").
#[cfg(feature = "psk")]
pub const ANNOUNCE_LEAD: Duration = Duration::from_secs(1);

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

/// Embedded: 2 key derivations per window, enough for one rotation and one
/// announcement. A derivation costs about 0.2 ms of CPU.
#[cfg(feature = "psk")]
const MAX_DERIVATIONS_EMBEDDED: u32 = 2;
/// Device: 4 key derivations per window.
#[cfg(feature = "psk")]
const MAX_DERIVATIONS_DEVICE: u32 = 4;
/// Server: 8 key derivations per window.
#[cfg(feature = "psk")]
const MAX_DERIVATIONS_SERVER: u32 = 8;
/// Headend: 16 key derivations per window.
#[cfg(feature = "psk")]
const MAX_DERIVATIONS_HEADEND: u32 = 16;
/// The derivation window on every profile: §7.6's one second between an
/// announcement and its use, the fastest legitimate rotation pace.
#[cfg(feature = "psk")]
const DERIVATION_WINDOW: Duration = ANNOUNCE_LEAD;

/// How much key-derivation work received packets may cause (§7.3's note:
/// a receiver may limit how often it processes a nonce change).
#[cfg(feature = "psk")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PskLimits {
    /// Derivations allowed per window, over which a packet or announcement
    /// under an unknown nonce is discarded.
    pub max_derivations: u32,
    /// The window.
    pub window: Duration,
}

#[cfg(feature = "psk")]
impl PskLimits {
    /// The preset of `profile`.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            max_derivations: profile.select(
                MAX_DERIVATIONS_EMBEDDED,
                MAX_DERIVATIONS_DEVICE,
                MAX_DERIVATIONS_SERVER,
                MAX_DERIVATIONS_HEADEND,
            ),
            window: DERIVATION_WINDOW,
        }
    }

    /// These limits with another derivation count.
    #[must_use]
    pub const fn with_max_derivations(mut self, max: u32) -> Self {
        self.max_derivations = max;
        self
    }

    /// These limits with another window.
    #[must_use]
    pub const fn with_window(mut self, window: Duration) -> Self {
        self.window = window;
        self
    }
}

/// Where a PSK endpoint draws its nonces: a cryptographically secure random
/// generator of the caller's (§7.2: "a random, non-zero nonce").
#[cfg(feature = "psk")]
pub trait NonceSource {
    /// A fresh random 32-bit value.
    fn random_u32(&mut self) -> u32;
}

/// PSK settings of a tunnel (§7). It holds no nonce: those come from the
/// endpoint's [`NonceSource`].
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
    /// The first GRE Sequence Number sent.
    pub initial_sequence: TunnelSeq,
}

impl TunnelConfig {
    /// A configuration announcing Reduced Overhead support (`V`) and no
    /// other capability, sequence numbers from 0.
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
            initial_sequence: TunnelSeq::new(0),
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
    /// The remote endpoint announced its next PSK nonce (§7.6), and its key
    /// was derived ahead.
    #[cfg(feature = "psk")]
    FutureNonce(Nonce),
    /// A packet was discarded (§5.1): counted as tunnel traffic once the
    /// tunnel is up, not used.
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
    /// Encrypted under this endpoint's own transmit nonce.
    OwnNonce,
    /// A new nonce over the caller's [`PskLimits`] derivation budget.
    DerivationBudget,
    /// A Future Nonce Announcement not acted on: received before any traffic
    /// under the current key decrypted, or naming a different value while an
    /// announced one is still unused (§7.6).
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
            Self::AnnouncementIgnored => "announcement ignored",
            Self::Malformed => "malformed",
        }
    }
}

broadcast_core::impl_spec_display!(DiscardReason);

#[cfg(feature = "psk")]
struct PskState {
    passphrases: Passphrases,
    key_length: PskKeyLength,
    limits: PskLimits,
    source: Box<dyn NonceSource + Send>,
    slot: PassphraseSlot,
    tx: (Nonce, PskKey),
    sent_under: BTreeSet<u32>,
    announced: Option<(Nonce, Instant)>,
    rx: PskDecryptor,
    rx_verified: bool,
    window_start: Option<Instant>,
    window_used: u32,
}

#[cfg(feature = "psk")]
impl core::fmt::Debug for PskState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PskState")
            .field("key_length", &self.key_length)
            .field("slot", &self.slot)
            .field("tx_nonce", &self.tx.0)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "psk")]
fn fresh_nonce(
    source: &mut dyn NonceSource,
    slot: PassphraseSlot,
    sent_under: &BTreeSet<u32>,
) -> Result<Nonce> {
    let slot_bit = match slot {
        PassphraseSlot::Even => 0,
        PassphraseSlot::Odd => Nonce::PASSPHRASE_BIT,
    };
    let value = (source.random_u32() & !Nonce::PASSPHRASE_BIT) | slot_bit;
    if value == 0 || sent_under.contains(&value) {
        return Err(InvalidField::new(
            "psk_nonce",
            "the nonce source repeated a value or gave zero (§7.2)",
        )
        .into());
    }
    Ok(Nonce::new(value))
}

#[cfg(feature = "psk")]
impl PskState {
    fn draw(&mut self) -> Result<Nonce> {
        fresh_nonce(self.source.as_mut(), self.slot, &self.sent_under)
    }

    fn switch_to(&mut self, nonce: Nonce) {
        self.sent_under.insert(nonce.get());
        let key = PskKey::derive(
            self.passphrases.get(nonce.passphrase()),
            nonce,
            self.key_length,
        );
        self.tx = (nonce, key);
        self.announced = None;
    }

    fn rotate(&mut self) -> Result<()> {
        let nonce = match self.announced {
            Some((n, _)) => n,
            None => self.draw()?,
        };
        self.switch_to(nonce);
        Ok(())
    }

    fn spend(&mut self, now: Instant) -> bool {
        let fresh = self
            .window_start
            .and_then(|s| s.checked_add(self.limits.window))
            .is_none_or(|end| now >= end);
        if fresh {
            self.window_start = Some(now);
            self.window_used = 0;
        }
        if self.window_used >= self.limits.max_derivations {
            return false;
        }
        self.window_used += 1;
        true
    }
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
            next_seq: config.initial_sequence,
            config,
            state: TunnelState::Idle,
            last_heard: None,
            next_keep_alive: None,
            disconnects_sent: 0,
            outgoing: VecDeque::new(),
            events: VecDeque::new(),
            #[cfg(feature = "psk")]
            psk: None,
        })
    }

    /// An idle endpoint encrypting under `psk`, drawing its first nonce from
    /// `nonces` now and every later one from it too.
    ///
    /// # Errors
    /// As [`new`](Self::new), or the source gave zero.
    #[cfg(feature = "psk")]
    pub fn with_psk(
        config: TunnelConfig,
        psk: PskConfig,
        nonces: Box<dyn NonceSource + Send>,
    ) -> Result<Self> {
        let mut tunnel = Self::new(config)?;
        let mut nonces = nonces;
        let sent_under = BTreeSet::new();
        let first = fresh_nonce(nonces.as_mut(), PassphraseSlot::Even, &sent_under)?;
        let key = PskKey::derive(&psk.passphrase, first, psk.key_length);
        let mut state = PskState {
            rx: PskDecryptor::new(psk.passphrase.clone()),
            passphrases: Passphrases::new(psk.passphrase),
            key_length: psk.key_length,
            limits: psk.limits,
            source: nonces,
            slot: PassphraseSlot::Even,
            tx: (first, key),
            sent_under,
            announced: None,
            rx_verified: false,
            window_start: None,
            window_used: 0,
        };
        state.sent_under.insert(first.get());
        tunnel.psk = Some(state);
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
    /// As [`send_datagram`](Self::send_datagram).
    pub fn start(&mut self, now: Instant) -> Result<()> {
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
    /// sequence numbers continuing, so nothing sent repeats a (key, IV)
    /// pair of the session before (§7.2).
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) while the tunnel
    /// is still running, or when the nonce source fails.
    pub fn restart(&mut self) -> Result<()> {
        if !self.state.ended() {
            return Err(InvalidField::new("tunnel", "restart only an ended tunnel").into());
        }
        #[cfg(feature = "psk")]
        if let Some(psk) = &mut self.psk {
            let nonce = psk.draw()?;
            psk.switch_to(nonce);
            psk.rx_verified = false;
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
    /// not carrying traffic (idle, disconnecting, closed or timed out), or
    /// when a PSK rotation at the sequence wrap fails.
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
    /// source.
    #[cfg(feature = "psk")]
    pub fn rekey(&mut self, now: Instant) -> Result<()> {
        let psk = self.psk_mut()?;
        if let Some((_, at)) = psk.announced
            && at
                .checked_add(ANNOUNCE_LEAD)
                .is_none_or(|ready| now < ready)
        {
            return Err(InvalidField::new(
                "rekey",
                "an announced nonce comes into use one second after its announcement (§7.6)",
            )
            .into());
        }
        psk.rotate()
    }

    /// Announce the nonce this endpoint will use next (§7.6), in the clear,
    /// and return it. Announcing again before it is in use repeats the same
    /// value.
    ///
    /// # Errors
    /// As [`rekey`](Self::rekey), or the tunnel is not sending.
    #[cfg(feature = "psk")]
    pub fn announce_nonce(&mut self, now: Instant) -> Result<Nonce> {
        if !self.state.sends() {
            return Err(not_sending());
        }
        let psk = self.psk_mut()?;
        let nonce = match psk.announced {
            Some((n, _)) => n,
            None => {
                let n = psk.draw()?;
                psk.announced = Some((n, now));
                n
            }
        };
        let mut wire = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT)
            .with_key_length(psk.key_length)
            .try_to_bytes()?;
        wire.extend_from_slice(&VsfPacket::FutureNonce(FutureNonce { nonce }).try_to_bytes()?);
        self.outgoing.push_back(wire);
        Ok(nonce)
    }

    /// Load `passphrase` into `slot` for sending and receiving (§7.4). The
    /// slot in use for sending cannot be replaced: load the other one, then
    /// [`switch_passphrase`](Self::switch_passphrase).
    ///
    /// # Errors
    /// [`Error::InvalidField`](crate::Error::InvalidField) for the slot in
    /// use or a tunnel without PSK.
    #[cfg(feature = "psk")]
    pub fn set_passphrase(&mut self, slot: PassphraseSlot, passphrase: Passphrase) -> Result<()> {
        let psk = self.psk_mut()?;
        if slot == psk.slot {
            return Err(
                InvalidField::new("passphrase_slot", "load the slot not in use (§7.4)").into(),
            );
        }
        psk.passphrases.set(slot, passphrase.clone());
        psk.rx.set_passphrase(slot, passphrase);
        if psk.announced.is_some_and(|(n, _)| n.passphrase() == slot) {
            psk.announced = None;
        }
        Ok(())
    }

    /// Send under the other passphrase from now on (§7.4): a new nonce with
    /// the inverted `B` bit.
    ///
    /// # Errors
    /// As [`set_passphrase`](Self::set_passphrase), or a failing source.
    #[cfg(feature = "psk")]
    pub fn switch_passphrase(&mut self) -> Result<()> {
        let psk = self.psk_mut()?;
        psk.slot = match psk.slot {
            PassphraseSlot::Even => PassphraseSlot::Odd,
            PassphraseSlot::Odd => PassphraseSlot::Even,
        };
        psk.announced = None;
        psk.rotate()
    }

    /// The nonce this endpoint sends under.
    #[cfg(feature = "psk")]
    #[must_use]
    pub fn psk_nonce(&self) -> Option<Nonce> {
        self.psk.as_ref().map(|p| p.tx.0)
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
    /// [`TunnelEvent::Discarded`]; once the tunnel is up it still counts as
    /// tunnel traffic (§5.1). Only a datagram that is not a GRE packet of
    /// version 0 at all is an error.
    ///
    /// # Errors
    /// The datagram is not a GRE packet of version 0.
    pub fn on_datagram(&mut self, datagram: &[u8], now: Instant) -> Result<()> {
        let packet = GrePacket::parse(datagram)?;
        if self.state.ended() {
            return Ok(());
        }
        let protocol_type = packet.header.protocol_type;
        let clear = match self.classify(&packet, now) {
            Ok(clear) => clear,
            Err(reason) => {
                self.traffic(now);
                self.discard(protocol_type, reason);
                return Ok(());
            }
        };
        let Ok(payload) = TunnelPayload::parse_for(protocol_type, &clear) else {
            self.traffic(now);
            self.discard(protocol_type, DiscardReason::Malformed);
            return Ok(());
        };
        if self.authentic(&packet.header, &payload) {
            self.heard(now)?;
        } else {
            self.traffic(now);
        }
        self.on_payload(&payload, &packet.header, now)
    }

    /// Traffic that keeps an established tunnel alive (§5.1) but does not
    /// bring an idle one up.
    fn traffic(&mut self, now: Instant) {
        if self.state != TunnelState::Idle {
            self.last_heard = Some(now);
        }
    }

    /// Whether a packet shows the remote endpoint is there: anything on a
    /// clear tunnel; on a PSK tunnel, an encrypted packet whose payload
    /// decrypted to a RIST message (the only check AES-CTR without
    /// authentication allows, §7.3), which also marks the current receive
    /// key as in use by the peer.
    #[cfg_attr(not(feature = "psk"), allow(unused_variables))]
    fn authentic(&mut self, header: &GreHeader, payload: &TunnelPayload<'_>) -> bool {
        #[cfg(feature = "psk")]
        if let Some(psk) = &mut self.psk {
            let recognised = header.nonce.is_some()
                && matches!(
                    payload,
                    TunnelPayload::Vsf(
                        VsfPacket::ReducedOverhead(_)
                            | VsfPacket::KeepAlive(_)
                            | VsfPacket::FutureNonce(_)
                    ) | TunnelPayload::LegacyKeepAlive(_)
                );
            if recognised {
                psk.rx_verified = true;
            }
            return recognised;
        }
        true
    }

    fn classify(
        &mut self,
        packet: &GrePacket<'_>,
        #[cfg_attr(not(feature = "psk"), allow(unused_variables))] now: Instant,
    ) -> core::result::Result<Vec<u8>, DiscardReason> {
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
        Ok(packet.body.to_vec())
    }

    #[cfg(feature = "psk")]
    fn open(
        psk: &mut PskState,
        packet: &GrePacket<'_>,
        now: Instant,
    ) -> core::result::Result<Vec<u8>, DiscardReason> {
        if packet.header.nonce.is_none() {
            let announcement = TunnelPayload::parse_for(packet.header.protocol_type, packet.body)
                .is_ok_and(|p| matches!(p, TunnelPayload::Vsf(VsfPacket::FutureNonce(_))));
            return if announcement {
                Ok(packet.body.to_vec())
            } else {
                Err(DiscardReason::NotEncrypted)
            };
        }
        let (nonce, _) = psk_words(&packet.header).map_err(|e| match e {
            PskHeaderError::InsecureIvLayout => DiscardReason::InsecureIvLayout,
            PskHeaderError::ZeroNonce => DiscardReason::ZeroNonce,
            _ => DiscardReason::Malformed,
        })?;
        if psk.sent_under.contains(&nonce.get()) {
            return Err(DiscardReason::OwnNonce);
        }
        let length = packet.header.key_length;
        if !psk.rx.has_key(nonce, length) {
            if !psk.spend(now) {
                return Err(DiscardReason::DerivationBudget);
            }
            psk.rx_verified = false;
        }
        psk.rx.decrypt(packet).map_err(|_| DiscardReason::Malformed)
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
        #[cfg_attr(not(feature = "psk"), allow(unused_variables))] header: &GreHeader,
        #[cfg_attr(not(feature = "psk"), allow(unused_variables))] now: Instant,
    ) -> Result<()> {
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
            #[cfg(feature = "psk")]
            TunnelPayload::Vsf(VsfPacket::FutureNonce(n)) => {
                self.on_announcement(n.nonce, header, now);
            }
            other => self.discard(other.protocol_type(), DiscardReason::Unsupported),
        }
        Ok(())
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
            psk.key_length
        };
        let reason = if !psk.rx_verified || psk.rx.has_pending() || nonce.get() == 0 {
            Some(DiscardReason::AnnouncementIgnored)
        } else if psk.rx.has_key(nonce, length) {
            None
        } else if !psk.spend(now) {
            Some(DiscardReason::DerivationBudget)
        } else if psk.rx.prepare(nonce, length) {
            None
        } else {
            Some(DiscardReason::AnnouncementIgnored)
        };
        match reason {
            Some(reason) => self.discard(protocol_type, reason),
            None => self.events.push_back(TunnelEvent::FutureNonce(nonce)),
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
        let header =
            GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT).with_sequence(self.next_seq);
        let mut payload = message.try_to_bytes()?;
        let header = self.protect(header, &mut payload);
        let mut wire = header.try_to_bytes()?;
        wire.extend_from_slice(&payload);
        self.outgoing.push_back(wire);
        let (next, wrapped) = self.next_seq.get().overflowing_add(1);
        self.next_seq = TunnelSeq::new(next);
        if wrapped {
            self.on_wrap()?;
        }
        Ok(())
    }

    #[cfg(feature = "psk")]
    fn on_wrap(&mut self) -> Result<()> {
        match &mut self.psk {
            Some(psk) => psk.rotate(),
            None => Ok(()),
        }
    }

    #[cfg(not(feature = "psk"))]
    fn on_wrap(&mut self) -> Result<()> {
        Ok(())
    }

    #[cfg(feature = "psk")]
    fn protect(&mut self, header: GreHeader, payload: &mut [u8]) -> GreHeader {
        let Some(psk) = &self.psk else {
            return header;
        };
        let (nonce, key) = &psk.tx;
        let header = header.with_nonce(*nonce, psk.key_length);
        if let Some(seq) = header.sequence {
            key.apply_keystream(seq, payload);
        }
        header
    }

    #[cfg(not(feature = "psk"))]
    fn protect(&mut self, header: GreHeader, _payload: &mut [u8]) -> GreHeader {
        header
    }
}
