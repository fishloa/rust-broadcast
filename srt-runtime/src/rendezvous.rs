//! Rendezvous handshake engine — `draft-sharabayko-srt-01` §4.3.2 (Rendezvous
//! Handshake), curated at `private/specs-verified/rules/srt-rendezvous.md`. Line cites below
//! (`LNNNN`) are the source draft's line numbers, exactly as recorded in that
//! curation.
//!
//! [`RendezvousHandshake`] is symmetric: both peers run the *same* engine
//! (unlike [`crate::caller::CallerHandshake`] / [`crate::listener::ListenerHandshake`],
//! which run different code for different roles). Which of the two logical
//! roles — **Initiator** or **Responder** — a given instance ends up playing
//! is decided at runtime by the **cookie contest** (§4.3.2, L2107-2135):
//! each side supplies its own 32-bit cookie to [`RendezvousHandshake::new`]
//! (this crate never reads a clock or a socket address — see
//! [`crate::cookie::derive_cookie`] for a ready-made, non-standardized
//! derivation helper, exactly as for [`crate::listener::ListenerHandshake`]),
//! and the greater cookie value wins ("becomes Initiator", L2133-2135).
//!
//! # State machine
//!
//! States are named exactly as the draft's Parallel Handshake Flow diagram
//! (§4.3.2.2, L2280, quoted verbatim): **Waving → Attention → Initiated →
//! Connected** (plus `Idle` before [`RendezvousHandshake::start`] is called —
//! not spec-named, mirrors [`crate::caller::CallerHandshakeState::Idle`] — and
//! `Rejected`/`TimedOut` terminal states, also not spec-named). Every
//! transition below is the Initiator table (L2301-2334) or Responder table
//! (L2336-2382), or a missing-packet recovery rule (L2383-2432).
//!
//! ## Serial vs Parallel flow: one engine, not two
//!
//! The draft narrates two "flows" (§4.3.2.1 Serial, L2140-2269; §4.3.2.2
//! Parallel, L2270-2432) that differ only in *message interleaving*, not in
//! any new transition rule: the Parallel flow's Initiator/Responder tables are
//! complete state × received-message tables, driven purely by message
//! content — so they already cover the Serial flow's crossing case. That case
//! is: a peer still in `Waving` (having sent its own WAVEAHAND but never
//! having received the other side's) receives a **CONCLUSION** directly
//! instead of a WAVEAHAND (§4.3.2.1 step 3, L2203-2219 — the draft calls the
//! resulting state "fine"). Tracing the draft's own worked example confirms
//! the action taken is identical to applying the Parallel Attention row to
//! that CONCLUSION: an Initiator receiving an extension-less CONCLUSION here
//! behaves exactly like the Initiator-Attention-row "no extensions" case
//! (L2312-2318); a Responder receiving a CONCLUSION+HSREQ here behaves
//! exactly like the Responder-Attention-row HSREQ case (L2360-2364) — because
//! by this point in the exchange the peer's role-appropriate first CONCLUSION
//! already carries whatever extension its role dictates (Initiator: HSREQ
//! immediately, L2286-2287; Responder: none until it has seen HSREQ,
//! L2357-2360/L2287-2288). This implementation therefore has **no separate
//! "Fine" state** — a received CONCLUSION while still in `Waving` dispatches
//! straight into the same Attention-row logic used when genuinely in
//! `Attention`, rather than inventing a fourth, behaviourally-divergent state
//! the tables do not define.
//!
//! ## Resolved ambiguities (not explicit in the curated rules)
//!
//! - **Cookie collision → rejection.** The draft says only "the connection
//!   will not be made until new, unique cookies are generated" (L2119-2124),
//!   describing an out-of-band retry, not a wire action. This engine surfaces
//!   it as [`RejectionReason::RdvCookie`] (Table 7 code `1009`, "rendezvous
//!   cookie collision" — an exact fit) rather than blocking or retrying
//!   internally; a driver that wants the "regenerate and retry" behaviour
//!   builds a fresh [`RendezvousHandshake`] with a new cookie.
//! - **CONCLUSION `SYN Cookie` field.** The draft specifies WAVEAHAND's SYN
//!   Cookie (L2156-2165) but not what later CONCLUSION/AGREEMENT messages
//!   carry in that field. Every message this engine sends after WAVEAHAND
//!   continues to carry *this side's own* cookie (never an echo of the peer's,
//!   unlike the Caller-Listener flood-protection cookie) — consistent with
//!   the cookie's role here being mutual identification/contest, not a
//!   flood-protection echo-token.
//! - **Stream ID.** §4.3 lists the Stream ID among the extensions of every
//!   handshake, requests come from the Initiator, and §4.3.2 says no more. The
//!   Initiator sends its configured Stream ID with its HSREQ, as libsrt does,
//!   and the Responder reports it in [`NegotiatedParams::stream_id`]. Which
//!   side is the Initiator is the cookie contest's choice, so a Stream ID that
//!   must arrive is configured on both sides: that of the Responder is not sent.
//! - **No Group Membership exchange.** It is not mentioned in §4.3.2: a
//!   configured group is not sent and `group` is always `None`.
//! - **Latency/flags reconciliation.** §4.3.2 does not restate the
//!   greater-latency / AND-flags rule from §4.3.1.2, but it is a property of
//!   the Handshake Extension Message itself (§3.2.1.1), not of the flow that
//!   carried it, so the same shared `handshake_sm` reconciliation helper used
//!   by the Caller-Listener flow is reused unchanged.
//! - **Duplicate WAVEAHAND while already `Attention`.** Not covered by either
//!   table (which only fire on the *first* WAVEAHAND). Treated as a benign
//!   duplicate: resend the last message, no state change.
//! - **Recovery rule 3 (data packet promotes a stuck Responder, L2413-2422)**
//!   is exposed as [`RendezvousHandshake::on_recovery_trigger`], since this
//!   engine's `feed` takes a [`ControlPacket`] (matching
//!   [`crate::caller::CallerHandshake`] / [`crate::listener::ListenerHandshake`]),
//!   not the data-plane [`crate::packet::SrtPacket`]; a driver that receives a
//!   `SrtPacket::Data` (or any Control packet normally only sent between
//!   connected parties — [`RendezvousHandshake::feed`] already treats any
//!   *inbound* non-Handshake `ControlPacket` this way for exactly this
//!   reason) calls it directly.
//!
//! Explicit non-goals of THIS module (the sans-IO engine): ARQ/loss, TSBPD
//! delivery, congestion control, AES key-wrap/unwrap crypto, and the Version-4
//! legacy Rendezvous path (L2101-2105, out of
//! scope of the draft excerpt this crate implements against). The `tokio`
//! socket adapter drives this engine as `io::SrtSocket::rendezvous`.

use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::error::InvalidField;
use core::time::Duration;

use crate::error::{Error, Result};
use crate::handshake_sm::{
    self, HANDSHAKE_VERSION_5, HandshakeConfig, HandshakeOutput, NegotiatedParams, RejectionReason,
    Retransmit, RetransmitStep, WireClock,
};
use crate::packet::number::{SocketId, SrtTimestamp};
use crate::packet::{
    ControlPacket, EncryptionField, ExtensionType, HandshakeExtensionFlags,
    HandshakeExtensionMessageFlags, HandshakeExtensions, HandshakePacket, HandshakeType,
    HsExtMessage,
};

/// Rendezvous handshake lifecycle state (`draft-sharabayko-srt-01` §4.3.2).
/// State names are exactly the Parallel Handshake Flow diagram (§4.3.2.2,
/// L2280): `Waving -> Attention -> Initiated -> Connected`. See the module
/// doc "Serial vs Parallel flow" note for why there is no separate state for
/// the Serial flow's "fine".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RendezvousHandshakeState {
    /// No handshake message sent yet. Not spec-named — mirrors
    /// [`crate::caller::CallerHandshakeState::Idle`].
    Idle,
    /// L2100/L2153/L2280 "waving"/"Waving": both parties' initial state.
    Waving,
    /// L2172/L2280 "attention"/"Attention": a WAVEAHAND was received, the
    /// cookie contest is resolved, awaiting the peer's CONCLUSION.
    Attention,
    /// L2234/L2280 "initiated"/"Initiated": role-appropriate extension
    /// content has been seen at least once; awaiting the peer's confirmation.
    Initiated,
    /// L2224/L2251/L2280 "connected"/"Connected": the handshake completed;
    /// [`NegotiatedParams`] are available.
    Connected,
    /// The handshake was rejected (locally, or by an explicit peer Table 7
    /// code). Not spec-named.
    Rejected,
    /// No response arrived after the configured retry budget. Not spec-named.
    TimedOut,
}

impl RendezvousHandshakeState {
    /// A short label for this state.
    pub fn name(&self) -> &'static str {
        match self {
            RendezvousHandshakeState::Idle => "Idle",
            RendezvousHandshakeState::Waving => "Waving",
            RendezvousHandshakeState::Attention => "Attention",
            RendezvousHandshakeState::Initiated => "Initiated",
            RendezvousHandshakeState::Connected => "Connected",
            RendezvousHandshakeState::Rejected => "Rejected",
            RendezvousHandshakeState::TimedOut => "TimedOut",
        }
    }
}

broadcast_core::impl_spec_display!(RendezvousHandshakeState);

/// The role a [`RendezvousHandshake`] plays, resolved by the cookie contest
/// (`draft-sharabayko-srt-01` §4.3.2, L2107-2135): "When one party's cookie
/// value is greater than its peer's, it wins the cookie contest and becomes
/// Initiator (the other party becomes the Responder)."
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RendezvousRole {
    /// Wins the cookie contest (the greater cookie value, L2133-2135). MUST
    /// attach the HSREQ extension (L2286-2287).
    Initiator,
    /// Loses the cookie contest. MUST attach the HSRSP extension
    /// (L2287-2288).
    Responder,
}

impl RendezvousRole {
    /// A short label for this role.
    pub fn name(&self) -> &'static str {
        match self {
            RendezvousRole::Initiator => "Initiator",
            RendezvousRole::Responder => "Responder",
        }
    }
}

broadcast_core::impl_spec_display!(RendezvousRole);

/// The sign bit of a 32-bit cookie, tested inside a wider (`i64`) type that
/// has not been sign-extended into that width — see [`cookie_contest`].
const COOKIE_SIGN_BIT: i64 = 0x8000_0000;

/// The cookie contest tie-break (issue #1064): given two cookies (this
/// side's and the peer's, both already known not to be equal — see
/// [`RendezvousHandshake::resolve_role`]), decide which side is
/// [`RendezvousRole::Initiator`].
///
/// A real SRT peer orders the two cookies as **signed** 32-bit integers, widened
/// with sign extension, where the draft's role rule only says the greater cookie
/// wins (`private/specs-verified/rules/srt-rendezvous.md`, "Cookie contest").
/// A plain unsigned `own_cookie > peer_cookie` disagrees with that peer for
/// roughly a quarter of all cookie pairs: whenever exactly one of the two
/// cookies has its top bit set, the sign-extending widen and the unsigned widen
/// order the pair differently, which showed up as an intermittent rendezvous
/// failure against a real peer (issue #1064, `tests/it/libsrt_rendezvous.rs`).
/// The exact tie-break below is that observed behaviour; no held text states
/// it.
///
/// The `HSD_DRAW` arm is unreachable here (the caller already handles
/// `own_cookie == peer_cookie` before this is called) and is not
/// reproduced — this function always returns a role.
fn cookie_contest(own_cookie: u32, peer_cookie: u32) -> RendezvousRole {
    // Each cookie as a signed 32-bit integer: the same bits, reinterpreted (not
    // converted).
    let req = i32::from_ne_bytes(own_cookie.to_ne_bytes());
    let res = i32::from_ne_bytes(peer_cookie.to_ne_bytes());
    let xreq = i64::from(req);
    let xres = i64::from(res);
    let contest = xreq - xres;

    if contest & COOKIE_SIGN_BIT != 0 {
        let revert = xres - xreq;
        if revert & COOKIE_SIGN_BIT != 0 && req > res {
            return RendezvousRole::Initiator;
        }
        return RendezvousRole::Responder;
    }

    RendezvousRole::Initiator
}

/// The Handshake Extension content found on one received CONCLUSION, keyed by
/// which side sends which (§4.3.2.2, L2282-2288). Internal to this module —
/// [`crate::handshake_sm::parse_peer_extensions`] does not distinguish
/// HSREQ from HSRSP, which the Rendezvous tables need to.
enum PeerHsExt {
    /// No Handshake Extension block present.
    None,
    /// An `HSREQ` block was present (only an Initiator sends this).
    HsReq(HsExtMessage),
    /// An `HSRSP` block was present (only a Responder sends this).
    HsRsp(HsExtMessage),
}

/// Walks `hp`'s extension blocks looking for an HSREQ or HSRSP Handshake
/// Extension Message. Returns [`Error::InvalidField`] on any malformed block
/// or malformed HSREQ/HSRSP contents — never panics on untrusted input.
fn parse_peer_hs_ext(hp: &HandshakePacket<'_>) -> Result<PeerHsExt> {
    let mut found = PeerHsExt::None;
    for block in hp.extensions.iter() {
        match block.ext_type {
            ExtensionType::HsReq => {
                let msg = block.as_hs_ext_message().map_err(|_| {
                    Error::InvalidField(InvalidField::new(
                        "HSREQ extension message",
                        "malformed contents",
                    ))
                })?;
                found = PeerHsExt::HsReq(msg);
            }
            ExtensionType::HsRsp => {
                let msg = block.as_hs_ext_message().map_err(|_| {
                    Error::InvalidField(InvalidField::new(
                        "HSRSP extension message",
                        "malformed contents",
                    ))
                })?;
                found = PeerHsExt::HsRsp(msg);
            }
            _ => {}
        }
    }
    Ok(found)
}

/// The Stream ID sent with an HSREQ; one that cannot be read is no reason to
/// refuse the connection.
fn peer_stream_id(hp: &HandshakePacket<'_>) -> Option<alloc::string::String> {
    hp.extensions
        .iter()
        .find(|block| block.ext_type == ExtensionType::Sid)
        .and_then(|block| block.as_stream_id().ok())
}

/// A driveable, symmetric SRT Rendezvous handshake
/// (`draft-sharabayko-srt-01` §4.3.2). See the module docs for the state
/// machine and the design decisions not explicit in the curated rules.
#[derive(Debug)]
pub struct RendezvousHandshake {
    own_socket_id: u32,
    own_cookie: u32,
    config: HandshakeConfig,
    state: RendezvousHandshakeState,
    role: Option<RendezvousRole>,
    peer_socket_id: u32,
    peer_cookie: u32,
    peer_hs_msg: Option<HsExtMessage>,
    /// The peer's `MTU` and `Maximum Flow Window Size` (§3.2.1), from the
    /// packet that carried its Handshake Extension Message.
    peer_limits: Option<(u32, u32)>,
    peer_stream_id: Option<alloc::string::String>,
    retransmit: Retransmit,
    clock: WireClock,
    negotiated: Option<NegotiatedParams>,
    #[cfg(feature = "crypto")]
    crypto_recovered: Option<handshake_sm::RecoveredSek>,
    #[cfg(feature = "crypto")]
    km_echo: Option<alloc::vec::Vec<u8>>,
    #[cfg(feature = "crypto")]
    kek_cache: crate::crypto::KekCache,
    #[cfg(feature = "crypto")]
    crypto_verified: bool,
    #[cfg(feature = "crypto")]
    keys: Option<crate::key_schedule::StreamKeys>,
}

impl RendezvousHandshake {
    /// Creates a fresh Rendezvous handshake in
    /// [`RendezvousHandshakeState::Idle`], with the 32-bit cookie this side
    /// will offer in the cookie contest (§4.3.2, L2107-2135). This crate never
    /// reads a clock or a socket address — see
    /// [`crate::cookie::derive_cookie`] for a ready-made,
    /// non-standardized derivation helper.
    ///
    /// With [`HandshakeConfig::crypto`] set, the Key Material this side sends
    /// if it wins the cookie contest carries a Salt and SEK derived from the
    /// configuration's seed and `nonce`, which must be fresh for this
    /// connection (see [`handshake_sm::ConnectionNonce`]).
    pub fn new(
        own_socket_id: u32,
        own_cookie: u32,
        config: HandshakeConfig,
        nonce: handshake_sm::ConnectionNonce,
    ) -> Self {
        #[cfg(feature = "crypto")]
        let keys = config
            .crypto
            .as_ref()
            .and_then(|crypto| crypto.connection_keys(config.encryption_field, &nonce));
        #[cfg(not(feature = "crypto"))]
        drop(nonce);
        RendezvousHandshake {
            own_socket_id,
            own_cookie,
            config,
            state: RendezvousHandshakeState::Idle,
            role: None,
            peer_socket_id: 0,
            peer_cookie: 0,
            peer_hs_msg: None,
            peer_limits: None,
            peer_stream_id: None,
            retransmit: Retransmit::default(),
            clock: WireClock::default(),
            negotiated: None,
            #[cfg(feature = "crypto")]
            crypto_recovered: None,
            #[cfg(feature = "crypto")]
            km_echo: None,
            #[cfg(feature = "crypto")]
            kek_cache: crate::crypto::KekCache::new(),
            #[cfg(feature = "crypto")]
            crypto_verified: false,
            #[cfg(feature = "crypto")]
            keys,
        }
    }

    /// Sets the time elapsed since the connection started; every packet built
    /// from here on carries it as its wire timestamp (§3.2.1). The machine reads
    /// no clock, so the driver calls this before each `start`, `feed` and `tick`.
    pub fn set_elapsed(&mut self, elapsed: core::time::Duration) {
        self.clock.set(elapsed);
    }

    /// The peer's SRT Socket ID once its first handshake packet has been accepted: later packets
    /// naming another Socket ID are not the peer's and are ignored.
    pub fn peer_socket_id(&self) -> Option<u32> {
        match self.state {
            RendezvousHandshakeState::Idle | RendezvousHandshakeState::Waving => None,
            _ => Some(self.peer_socket_id),
        }
    }

    /// The current state.
    pub fn state(&self) -> RendezvousHandshakeState {
        self.state
    }

    /// The role resolved by the cookie contest, once past
    /// [`RendezvousHandshakeState::Waving`].
    pub fn role(&self) -> Option<RendezvousRole> {
        self.role
    }

    /// The negotiated parameters, once [`RendezvousHandshakeState::Connected`].
    pub fn negotiated(&self) -> Option<&NegotiatedParams> {
        self.negotiated.as_ref()
    }

    /// Builds the initial WAVEAHAND handshake (§4.3.2, L2100/L2153-2170:
    /// Version 5, this side's own cookie, no extensions) and transitions to
    /// [`RendezvousHandshakeState::Waving`].
    ///
    /// # Errors
    /// [`Error::HandshakeOutOfSequence`] if called more than once.
    pub fn start(&mut self) -> Result<Vec<u8>> {
        if self.state != RendezvousHandshakeState::Idle {
            return Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "start() called after the handshake already began",
            });
        }
        let hp = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::CONNECTION_REQUEST, // Unknown yet — mirrors CallerHandshake::start's INDUCTION.
            version: HANDSHAKE_VERSION_5,
            encryption_field: self.config.encryption_field,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Wavehand,
            srt_socket_id: self.own_socket_id,
            syn_cookie: self.own_cookie,
            peer_ip: self.config.local_ip,
            extensions: HandshakeExtensions(Vec::new()),
        };
        let bytes = handshake_sm::build_bytes(hp)?;
        self.retransmit.arm(&bytes);
        self.state = RendezvousHandshakeState::Waving;
        Ok(bytes)
    }

    /// Feeds an inbound control packet.
    ///
    /// A non-Handshake `ControlPacket` fed while this side is a Responder
    /// stuck in [`RendezvousHandshakeState::Initiated`] is treated as
    /// missing-packet recovery rule 3 (L2413-2422: "any control packet
    /// normally only sent between connected parties") rather than an error —
    /// see [`Self::on_recovery_trigger`] for the data-packet analogue.
    ///
    /// # Errors
    /// [`Error::UnexpectedControlPacket`] for a non-Handshake packet outside
    /// that one recovery case; [`Error::HandshakeOutOfSequence`] if fed before
    /// [`Self::start`] or after a terminal state (a driver bug, not a peer
    /// protocol failure).
    pub fn feed(&mut self, packet: &ControlPacket<'_>) -> Result<Vec<HandshakeOutput>> {
        let hp = match packet {
            ControlPacket::Handshake(hp) => hp,
            other => {
                if self.state == RendezvousHandshakeState::Initiated
                    && self.role == Some(RendezvousRole::Responder)
                {
                    return self.enter_connected();
                }
                return Err(Error::UnexpectedControlPacket {
                    actual: other.control_type().name(),
                });
            }
        };
        if let Some(reason) = RejectionReason::from_handshake_type(hp.handshake_type) {
            return Ok(self.reject(reason));
        }
        if hp.version != HANDSHAKE_VERSION_5 {
            // §4.3.2, L2101-2105: Version-4 legacy Rendezvous is out of scope.
            return Ok(self.reject(RejectionReason::Version));
        }
        if (hp.initial_seq_number > crate::packet::SEQ_NUMBER_MASK
            || hp.mtu == 0
            || hp.max_flow_window_size == 0)
            && self.state != RendezvousHandshakeState::Idle
        {
            return Ok(self.reject(RejectionReason::Rogue));
        }
        if matches!(
            self.state,
            RendezvousHandshakeState::Attention
                | RendezvousHandshakeState::Initiated
                | RendezvousHandshakeState::Connected
        ) && (hp.srt_socket_id != self.peer_socket_id || hp.syn_cookie != self.peer_cookie)
        {
            return Ok(Vec::new());
        }
        match self.state {
            RendezvousHandshakeState::Idle => Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "feed() called before start()",
            }),
            RendezvousHandshakeState::Waving => self.on_waving(hp),
            RendezvousHandshakeState::Attention => self.on_attention(hp),
            RendezvousHandshakeState::Initiated => self.on_initiated(hp),
            RendezvousHandshakeState::Connected => self.on_connected(hp),
            RendezvousHandshakeState::Rejected | RendezvousHandshakeState::TimedOut => {
                Err(Error::HandshakeOutOfSequence {
                    state: self.state.name(),
                    reason: "handshake already reached a terminal state",
                })
            }
        }
    }

    /// Convenience wrapper: parses `bytes` as a [`ControlPacket`] then
    /// [`Self::feed`]s it.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Result<Vec<HandshakeOutput>> {
        let packet = ControlPacket::parse(bytes)?;
        self.feed(&packet)
    }

    /// Missing-packet recovery rule 3 (§4.3.2.2, L2413-2422): call this when
    /// the driver receives a data packet (`SrtPacket::Data`) while this side
    /// has not yet reached [`RendezvousHandshakeState::Connected`]. A no-op
    /// (`Ok(Vec::new())`) unless this side is a Responder stuck in
    /// [`RendezvousHandshakeState::Initiated`] — the one case the draft says
    /// is "exceptionally allowed" to promote to Connected "as if it had
    /// received AGREEMENT".
    pub fn on_recovery_trigger(&mut self) -> Result<Vec<HandshakeOutput>> {
        if self.state == RendezvousHandshakeState::Initiated
            && self.role == Some(RendezvousRole::Responder)
        {
            self.enter_connected()
        } else {
            Ok(Vec::new())
        }
    }

    /// Advances retransmit timing by one caller-defined tick, mirroring
    /// [`crate::caller::CallerHandshake::tick`] /
    /// [`crate::listener::ListenerHandshake::tick`].
    pub fn tick(&mut self, elapsed: Duration) -> Vec<HandshakeOutput> {
        if matches!(
            self.state,
            RendezvousHandshakeState::Idle
                | RendezvousHandshakeState::Connected
                | RendezvousHandshakeState::Rejected
                | RendezvousHandshakeState::TimedOut
        ) {
            return Vec::new();
        }
        let step = self.retransmit.tick(elapsed, &self.config);
        if matches!(step, RetransmitStep::TimedOut) {
            self.state = RendezvousHandshakeState::TimedOut;
        }
        step.into_outputs()
    }

    /// [`RendezvousHandshakeState::Waving`]: the first message ever received
    /// from the peer — either a genuine WAVEAHAND (§4.3.2.2 Waving row,
    /// L2301-2306 Initiator / L2336-2342 Responder) or, in the Serial flow's
    /// crossing case, a CONCLUSION directly (see module docs). Either way the
    /// cookie contest is resolved here, from `hp.syn_cookie`.
    fn on_waving(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if !matches!(
            hp.handshake_type,
            HandshakeType::Wavehand | HandshakeType::Conclusion
        ) {
            return Ok(self.reject(RejectionReason::Rogue));
        }
        self.peer_socket_id = hp.srt_socket_id;
        let role = match self.resolve_role(hp.syn_cookie) {
            Ok(r) => r,
            Err(_) => return Ok(self.reject(RejectionReason::RdvCookie)),
        };
        self.peer_cookie = hp.syn_cookie;
        self.role = Some(role);

        if hp.handshake_type == HandshakeType::Wavehand {
            self.state = RendezvousHandshakeState::Attention;
            match role {
                // Initiator Waving row (L2301-2306): send CONCLUSION+HSREQ.
                RendezvousRole::Initiator => self.send_conclusion(Some(ExtensionType::HsReq)),
                // Responder Waving row (L2336-2342): send CONCLUSION, no
                // extensions (it has not seen the peer's HSREQ yet).
                RendezvousRole::Responder => self.send_conclusion(None),
            }
        } else {
            // Serial-flow crossing (§4.3.2.1 step 3, L2203-2219): apply the
            // same content-driven Attention-row logic (module docs).
            self.on_attention_conclusion(hp, role)
        }
    }

    /// [`RendezvousHandshakeState::Attention`]: a WAVEAHAND was already seen
    /// and processed; only a CONCLUSION (Attention row) or a duplicate
    /// WAVEAHAND (not covered by either table — treated as a benign resend,
    /// module docs) is expected here.
    fn on_attention(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        let role = self.role.ok_or(Error::HandshakeOutOfSequence {
            state: self.state.name(),
            reason: "no role was resolved before the Attention state",
        })?;
        if hp.handshake_type == HandshakeType::Conclusion {
            return self.on_attention_conclusion(hp, role);
        }
        if hp.handshake_type == HandshakeType::Wavehand {
            return Ok(self.resend());
        }
        Ok(self.reject(RejectionReason::Rogue))
    }

    /// The Attention row's CONCLUSION-handling logic (§4.3.2.2, L2307-2320
    /// Initiator / L2343-2364 Responder), shared between a genuine
    /// [`RendezvousHandshakeState::Attention`] and the Serial-flow crossing
    /// case fed straight from [`RendezvousHandshakeState::Waving`].
    fn on_attention_conclusion(
        &mut self,
        hp: &HandshakePacket<'_>,
        role: RendezvousRole,
    ) -> Result<Vec<HandshakeOutput>> {
        self.peer_socket_id = hp.srt_socket_id;
        let ext = match parse_peer_hs_ext(hp) {
            Ok(e) => e,
            Err(_) => return Ok(self.reject(RejectionReason::Rogue)),
        };
        match (role, ext) {
            (RendezvousRole::Initiator, PeerHsExt::None) => {
                // L2312-2318: no extensions -> Initiated, still send
                // CONCLUSION+HSREQ.
                self.state = RendezvousHandshakeState::Initiated;
                self.send_conclusion(Some(ExtensionType::HsReq))
            }
            (RendezvousRole::Initiator, PeerHsExt::HsRsp(msg)) => {
                // L2318-2320: contains HSRSP -> Connected, send AGREEMENT.
                self.peer_hs_msg = Some(msg);
                self.peer_limits = Some((hp.mtu, hp.max_flow_window_size));
                #[cfg(feature = "crypto")]
                {
                    let parsed = match handshake_sm::parse_peer_extensions(hp) {
                        Ok(p) => p,
                        Err(_) => return Ok(self.reject(RejectionReason::Rogue)),
                    };
                    match (&self.config.crypto, parsed.km) {
                        (Some(crypto), Some(km)) => {
                            if !self.keys.as_ref().is_some_and(|keys| {
                                handshake_sm::verify_km_echo(crypto.passphrase(), keys, &km)
                            }) {
                                return Ok(self.reject(RejectionReason::BadSecret));
                            }
                            self.crypto_verified = true;
                        }
                        (Some(_), None) | (None, Some(_)) => {
                            return Ok(self.reject(RejectionReason::Unsecure));
                        }
                        (None, None) => {}
                    }
                }
                self.enter_connected()
            }
            (RendezvousRole::Responder, PeerHsExt::None) => {
                // L2357-2360: no extensions yet -> resend the empty
                // CONCLUSION, remain in Attention.
                self.state = RendezvousHandshakeState::Attention;
                self.send_conclusion(None)
            }
            (RendezvousRole::Responder, PeerHsExt::HsReq(msg)) => {
                // L2360-2364: HSREQ present -> Initiated, send
                // CONCLUSION+HSRSP.
                self.peer_hs_msg = Some(msg);
                self.peer_limits = Some((hp.mtu, hp.max_flow_window_size));
                self.peer_stream_id = peer_stream_id(hp);
                #[cfg(feature = "crypto")]
                if let Some(rejected) = self.accept_peer_crypto(hp) {
                    return Ok(rejected);
                }
                self.state = RendezvousHandshakeState::Initiated;
                self.send_conclusion(Some(ExtensionType::HsRsp))
            }
            // A peer sending the extension kind only its own role should ever
            // send (HSREQ into an Initiator, HSRSP into a Responder) is not a
            // transition either table defines — reject rather than guess.
            _ => Ok(self.reject(RejectionReason::Rogue)),
        }
    }

    /// [`RendezvousHandshakeState::Initiated`] (§4.3.2.2, L2321-2334 Initiator
    /// / L2365-2382 Responder), including the idempotent-resend recovery
    /// rules (L2383-2422).
    fn on_initiated(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        let role = self.role.ok_or(Error::HandshakeOutOfSequence {
            state: self.state.name(),
            reason: "no role was resolved before the Initiated state",
        })?;
        if hp.handshake_type == HandshakeType::Wavehand {
            return Ok(self.resend());
        }
        match role {
            RendezvousRole::Initiator => {
                if hp.handshake_type != HandshakeType::Conclusion {
                    return Ok(self.reject(RejectionReason::Rogue));
                }
                let ext = match parse_peer_hs_ext(hp) {
                    Ok(e) => e,
                    Err(_) => return Ok(self.reject(RejectionReason::Rogue)),
                };
                match ext {
                    // L2325: "REMAINS IN THIS STATE" — still resend
                    // CONCLUSION+HSREQ.
                    PeerHsExt::None => self.send_conclusion(Some(ExtensionType::HsReq)),
                    // L2325-2334ish: contains HSRSP -> Connected, AGREEMENT.
                    PeerHsExt::HsRsp(msg) => {
                        self.peer_hs_msg = Some(msg);
                        self.peer_limits = Some((hp.mtu, hp.max_flow_window_size));
                        #[cfg(feature = "crypto")]
                        {
                            let parsed = match handshake_sm::parse_peer_extensions(hp) {
                                Ok(p) => p,
                                Err(_) => return Ok(self.reject(RejectionReason::Rogue)),
                            };
                            match (&self.config.crypto, parsed.km) {
                                (Some(crypto), Some(km)) => {
                                    if !self.keys.as_ref().is_some_and(|keys| {
                                        handshake_sm::verify_km_echo(crypto.passphrase(), keys, &km)
                                    }) {
                                        return Ok(self.reject(RejectionReason::BadSecret));
                                    }
                                    self.crypto_verified = true;
                                }
                                (Some(_), None) | (None, Some(_)) => {
                                    return Ok(self.reject(RejectionReason::Unsecure));
                                }
                                (None, None) => {}
                            }
                        }
                        self.enter_connected()
                    }
                    PeerHsExt::HsReq(_) => Ok(self.reject(RejectionReason::Rogue)),
                }
            }
            RendezvousRole::Responder => {
                if hp.handshake_type == HandshakeType::Agreement {
                    // Responder Initiated row: AGREEMENT -> respond AGREEMENT,
                    // switch to Connected.
                    return self.enter_connected();
                }
                if hp.handshake_type != HandshakeType::Conclusion {
                    return Ok(self.reject(RejectionReason::Rogue));
                }
                let ext = match parse_peer_hs_ext(hp) {
                    Ok(e) => e,
                    Err(_) => return Ok(self.reject(RejectionReason::Rogue)),
                };
                match ext {
                    // Recovery rule 2 (L2391-2395): MUST always resend HSRSP,
                    // even if this HSREQ was already seen and processed once.
                    PeerHsExt::HsReq(msg) => {
                        self.peer_hs_msg = Some(msg);
                        self.peer_limits = Some((hp.mtu, hp.max_flow_window_size));
                        self.peer_stream_id = peer_stream_id(hp);
                        #[cfg(feature = "crypto")]
                        if let Some(rejected) = self.accept_peer_crypto(hp) {
                            return Ok(rejected);
                        }
                        self.send_conclusion(Some(ExtensionType::HsRsp))
                    }
                    _ => Ok(self.reject(RejectionReason::Rogue)),
                }
            }
        }
    }

    /// [`RendezvousHandshakeState::Connected`] (Initiator row item 4,
    /// L2331-2334; Responder row item 4, L2377-2381): normally no more
    /// handshake traffic, but a repeated CONCLUSION is answered with another
    /// AGREEMENT (recovery rule 4, L2424-2432, from the other side's point of
    /// view); anything else is disregarded rather than regressing a completed
    /// handshake.
    fn on_connected(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if hp.handshake_type == HandshakeType::Conclusion {
            return self.send_agreement();
        }
        Ok(Vec::new())
    }

    /// The cookie contest (§4.3.2, L2107-2135). Identical cookies are a
    /// collision the draft says must not connect (L2119-2124) — surfaced by
    /// the caller as [`RejectionReason::RdvCookie`].
    ///
    /// The draft's prose ("cookie value is greater than its peer's") reads
    /// like a plain unsigned comparison, but a cookie is derived from a hash
    /// (`derive_cookie`) and is effectively a uniformly random 32-bit value
    /// — a plain `own_cookie > peer_cookie` unsigned compare gives the wrong
    /// answer for roughly a quarter of all cookie pairs relative to a real
    /// libsrt peer (whose own comparison is signed, not unsigned), which
    /// shows up as an intermittent rendezvous failure against libsrt with no
    /// pattern visible from either side alone (issue #1064). See
    /// [`cookie_contest`].
    fn resolve_role(&self, peer_cookie: u32) -> Result<RendezvousRole> {
        if peer_cookie == self.own_cookie {
            return Err(Error::InvalidField(InvalidField::new(
                "rendezvous cookie",
                "identical to the peer's cookie (collision, L2119-2124)",
            )));
        }
        Ok(cookie_contest(self.own_cookie, peer_cookie))
    }

    #[cfg(feature = "crypto")]
    fn accept_peer_crypto(&mut self, hp: &HandshakePacket<'_>) -> Option<Vec<HandshakeOutput>> {
        let parsed = match handshake_sm::parse_peer_extensions(hp) {
            Ok(p) => p,
            Err(_) => return Some(self.reject(RejectionReason::Rogue)),
        };
        match (&self.config.crypto, parsed.km) {
            (Some(crypto), Some(km)) => {
                match handshake_sm::recover_sek(crypto.passphrase(), &km, &mut self.kek_cache) {
                    Ok((sek, salt)) => {
                        self.crypto_recovered = Some((sek, salt));
                        let mut contents = alloc::vec![0u8; km.serialized_len()];
                        match km.serialize_into(&mut contents) {
                            Ok(_) => self.km_echo = Some(contents),
                            Err(_) => return Some(self.reject(RejectionReason::Rogue)),
                        }
                    }
                    Err(_) => return Some(self.reject(RejectionReason::BadSecret)),
                }
            }
            (Some(_), None) | (None, Some(_)) => {
                return Some(self.reject(RejectionReason::Unsecure));
            }
            (None, None) => {}
        }
        None
    }

    fn reject(&mut self, reason: RejectionReason) -> Vec<HandshakeOutput> {
        self.state = RendezvousHandshakeState::Rejected;
        vec![HandshakeOutput::Rejected(reason)]
    }

    fn resend(&mut self) -> Vec<HandshakeOutput> {
        match self.retransmit.last_sent() {
            Some(bytes) => vec![HandshakeOutput::Send(bytes.to_vec())],
            None => Vec::new(),
        }
    }

    /// Builds and sends a CONCLUSION: `ext_type` picks HSREQ/HSRSP, or `None`
    /// for the extension-less greeting (§4.3.2.2, L2286-2288).
    fn send_conclusion(&mut self, ext_type: Option<ExtensionType>) -> Result<Vec<HandshakeOutput>> {
        let ext_contents = match ext_type {
            None => None,
            Some(_) => {
                let hs_msg = HsExtMessage {
                    srt_version: self.config.srt_version,
                    srt_flags: self.config.flags,
                    receiver_tsbpd_delay: self.config.latency,
                    sender_tsbpd_delay: self.config.latency,
                };
                let stream_id = self
                    .config
                    .stream_id
                    .as_deref()
                    .filter(|_| ext_type == Some(ExtensionType::HsReq));
                Some(handshake_sm::ConclusionExtensionContents::new(
                    hs_msg, stream_id, None,
                ))
            }
        };
        // §6.1.5: the Initiator (cookie-contest winner) sends the Key
        // Material request piggybacked on its CONCLUSION's HSREQ block;
        // the Responder echoes it back on its HSRSP CONCLUSION.
        #[cfg(feature = "crypto")]
        let mut ext_contents = ext_contents;
        #[cfg(feature = "crypto")]
        if let Some(contents) = ext_contents.as_mut() {
            if ext_type == Some(ExtensionType::HsReq)
                && let Some(crypto) = &self.config.crypto
            {
                let keys = self.keys.as_ref().ok_or(Error::InvalidConfig {
                    field: "handshake.encryption_field",
                    rule: "key material requires an advertised AES cipher",
                })?;
                contents.set_key_material(
                    ExtensionType::KmReq,
                    handshake_sm::build_key_material_contents(crypto.passphrase(), keys)?,
                );
            }
            if ext_type == Some(ExtensionType::HsRsp)
                && let Some(echo) = &self.km_echo
            {
                contents.set_key_material(ExtensionType::KmRsp, echo.clone());
            }
        }
        let (extensions, ext_flags) = match (&ext_type, &ext_contents) {
            (Some(t), Some(contents)) => handshake_sm::build_conclusion_extensions(*t, contents),
            _ => (HandshakeExtensions(Vec::new()), 0),
        };
        let hp = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: self.config.encryption_field,
            extension_field: HandshakeExtensionFlags::new(ext_flags),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: self.own_socket_id,
            syn_cookie: self.own_cookie,
            peer_ip: self.config.local_ip,
            extensions,
        };
        let bytes = handshake_sm::build_bytes(hp)?;
        self.retransmit.arm_fresh(&bytes);
        Ok(vec![HandshakeOutput::Send(bytes)])
    }

    /// Builds and sends an AGREEMENT: no extensions (§4.3.2.1, L2224-2230).
    fn send_agreement(&mut self) -> Result<Vec<HandshakeOutput>> {
        let hp = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Agreement,
            srt_socket_id: self.own_socket_id,
            syn_cookie: self.own_cookie,
            peer_ip: self.config.local_ip,
            extensions: HandshakeExtensions(Vec::new()),
        };
        let bytes = handshake_sm::build_bytes(hp)?;
        self.retransmit.arm_fresh(&bytes);
        Ok(vec![HandshakeOutput::Send(bytes)])
    }

    /// Reaches [`RendezvousHandshakeState::Connected`]: builds
    /// [`NegotiatedParams`] from `self.peer_hs_msg` (always captured by every
    /// caller of this method before it is called) and sends the AGREEMENT
    /// every documented transition into Connected requires.
    fn enter_connected(&mut self) -> Result<Vec<HandshakeOutput>> {
        let negotiated = self.build_negotiated()?;
        self.negotiated = Some(negotiated.clone());
        self.state = RendezvousHandshakeState::Connected;
        let mut out = self.send_agreement()?;
        out.push(HandshakeOutput::Connected(negotiated));
        Ok(out)
    }

    fn build_negotiated(&self) -> Result<NegotiatedParams> {
        let (Some(peer_msg), Some((peer_mtu, peer_mfw))) = (self.peer_hs_msg, self.peer_limits)
        else {
            return Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "reached Connected without the peer's Handshake Extension Message",
            });
        };
        let negotiated = NegotiatedParams {
            version: HANDSHAKE_VERSION_5,
            flags: HandshakeExtensionMessageFlags::new(
                self.config.flags.get() & peer_msg.srt_flags.get(),
            ),
            latency: handshake_sm::negotiate_latency(self.config.latency, &peer_msg),
            own_socket_id: self.own_socket_id,
            peer_socket_id: self.peer_socket_id,
            mtu: self.config.mtu.min(peer_mtu),
            max_flow_window_size: self.config.max_flow_window_size.min(peer_mfw),
            stream_id: match self.role {
                Some(RendezvousRole::Initiator) => self.config.stream_id.clone(),
                _ => self.peer_stream_id.clone(),
            },
            group: None,
            #[cfg(feature = "crypto")]
            sek: {
                match self.role {
                    Some(RendezvousRole::Initiator) => {
                        if self.config.crypto.is_some() && self.crypto_verified {
                            self.keys
                                .as_ref()
                                .map(|k| handshake_sm::SecretBytes::new(k.sek.to_vec()))
                        } else {
                            None
                        }
                    }
                    Some(RendezvousRole::Responder) => {
                        self.crypto_recovered.as_ref().map(|(sek, _)| sek.clone())
                    }
                    None => None,
                }
            },
            #[cfg(feature = "crypto")]
            salt: {
                match self.role {
                    Some(RendezvousRole::Initiator) => {
                        if self.config.crypto.is_some() && self.crypto_verified {
                            self.keys.as_ref().map(|k| k.salt)
                        } else {
                            None
                        }
                    }
                    Some(RendezvousRole::Responder) => {
                        self.crypto_recovered.as_ref().map(|(_, salt)| *salt)
                    }
                    None => None,
                }
            },
            #[cfg(feature = "crypto")]
            passphrase: None,
        };
        #[cfg(feature = "crypto")]
        let negotiated = NegotiatedParams {
            passphrase: negotiated
                .sek
                .as_ref()
                .and(self.config.crypto.as_ref())
                .map(|crypto| handshake_sm::SecretBytes::new(crypto.passphrase().to_vec())),
            ..negotiated
        };
        Ok(negotiated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::handshake::HS_EXT_FLAG_HSREQ;

    #[test]
    fn start_is_idempotent_guard() {
        let mut r = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        assert!(r.start().is_ok());
        assert!(matches!(
            r.start(),
            Err(crate::error::Error::HandshakeOutOfSequence { .. })
        ));
    }

    #[test]
    fn wavehand_wire_values_match_draft_4_3_2() {
        let mut r = RendezvousHandshake::new(
            0xAAAA_BBBB,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let bytes = r.start().unwrap();
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.version, HANDSHAKE_VERSION_5);
                assert_eq!(hp.handshake_type, HandshakeType::Wavehand);
                assert_eq!(hp.srt_socket_id, 0xAAAA_BBBB);
                assert_eq!(hp.syn_cookie, 0xC0FF_EE00);
                assert_eq!(hp.extension_field.get(), 0);
            }
            _ => panic!("expected handshake"),
        }
        assert_eq!(r.state(), RendezvousHandshakeState::Waving);
    }

    fn wavehand(socket_id: u32, cookie: u32) -> ControlPacket<'static> {
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Wavehand,
            srt_socket_id: socket_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        })
    }

    #[test]
    fn greater_cookie_wins_initiator() {
        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        b.start().unwrap();

        a.feed(&wavehand(2, 100)).unwrap();
        b.feed(&wavehand(1, 500)).unwrap();

        assert_eq!(a.role(), Some(RendezvousRole::Initiator));
        assert_eq!(b.role(), Some(RendezvousRole::Responder));
        assert_eq!(a.state(), RendezvousHandshakeState::Attention);
        assert_eq!(b.state(), RendezvousHandshakeState::Attention);
    }

    /// Sign-boundary cookie-contest table (issue #1064). Every case here
    /// pins `cookie_contest`'s result against the libsrt algorithm it ports
    /// — hand-traced from `CUDT::backwardCompatibleCookieContest`, not
    /// re-derived from this crate's own implementation (the point is
    /// catching a misport, not just re-checking `contest > 0`).
    ///
    /// A plain unsigned `own_cookie > peer_cookie` compare (this function's
    /// pre-#1064 behavior) gives the OPPOSITE answer to several of these —
    /// marked below — because it doesn't reinterpret either cookie as
    /// signed before comparing.
    #[test]
    fn cookie_contest_sign_boundary_table() {
        let cases: &[(u32, u32, RendezvousRole, &str)] = &[
            // Both positive as i32 (top bit clear): signed and unsigned
            // agree — the ordinary case.
            (
                500,
                100,
                RendezvousRole::Initiator,
                "both positive, own > peer",
            ),
            (
                100,
                500,
                RendezvousRole::Responder,
                "both positive, own < peer",
            ),
            // Exactly one cookie has the top bit set: signed and unsigned
            // DISAGREE. libsrt's signed compare makes the negative
            // (top-bit-set) one lose regardless of its unsigned magnitude.
            (
                0xAAAA_0002,
                0x1111_0001,
                RendezvousRole::Responder,
                "own top-bit-set (negative), peer positive — unsigned would say Initiator",
            ),
            (
                0x1111_0001,
                0xAAAA_0002,
                RendezvousRole::Initiator,
                "own positive, peer top-bit-set (negative) — unsigned would say Responder",
            ),
            // Both top-bit-set (both negative as i32): signed compare among
            // two negatives, still needs to agree with libsrt, not just
            // "unsigned compare of the raw bit pattern" (which happens to
            // still hold here since the *relative* order of two same-signed
            // values is the same either way — included as a same-sign
            // sanity check, not a disagreement case).
            (
                0xFFFF_FFFF,
                0x8000_0000,
                RendezvousRole::Initiator,
                "both negative, own > peer",
            ),
            (
                0x8000_0000,
                0xFFFF_FFFF,
                RendezvousRole::Responder,
                "both negative, own < peer",
            ),
            // The exact halfway point (`own - peer == i32::MIN`, `0x8000_0000`
            // as the wrapping 32-bit difference): libsrt's own tie-break for
            // this specific case falls back to a raw signed `req > res`
            // comparison of the two cookies themselves (see `cookie_contest`'s
            // doc) rather than the contest direction.
            (
                0x8000_0000,
                0,
                RendezvousRole::Responder,
                "halfway point, own negative vs peer zero: raw signed own(<0) > peer(0) is false",
            ),
            (
                0,
                0x8000_0000,
                RendezvousRole::Initiator,
                "halfway point, own zero vs peer negative: raw signed own(0) > peer(<0) is true",
            ),
        ];
        for &(own, peer, expected, why) in cases {
            let got = cookie_contest(own, peer);
            assert_eq!(
                got, expected,
                "own={own:#010x} peer={peer:#010x}: expected {expected:?}, got {got:?} ({why})"
            );
        }
    }

    #[test]
    fn identical_cookies_are_rejected_as_a_collision() {
        let mut a = RendezvousHandshake::new(
            1,
            0x00C0_FFEE,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        let outputs = a.feed(&wavehand(2, 0x00C0_FFEE)).unwrap();
        assert_eq!(
            outputs,
            vec![HandshakeOutput::Rejected(RejectionReason::RdvCookie)]
        );
        assert_eq!(a.state(), RendezvousHandshakeState::Rejected);
    }

    #[test]
    fn initiator_attention_entry_sends_hsreq() {
        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        let outputs = a.feed(&wavehand(2, 100)).unwrap();
        assert_eq!(outputs.len(), 1);
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        };
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.handshake_type, HandshakeType::Conclusion);
                assert_eq!(
                    hp.extension_field.get() & HS_EXT_FLAG_HSREQ,
                    HS_EXT_FLAG_HSREQ
                );
                let blocks: Vec<_> = hp.extensions.iter().collect();
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].ext_type, ExtensionType::HsReq);
            }
            _ => panic!("expected handshake"),
        }
    }

    #[test]
    fn responder_attention_entry_sends_empty_conclusion() {
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        let outputs = b.feed(&wavehand(1, 500)).unwrap();
        assert_eq!(outputs.len(), 1);
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        };
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.handshake_type, HandshakeType::Conclusion);
                assert_eq!(hp.extension_field.get(), 0);
                assert_eq!(hp.extensions.iter().count(), 0);
            }
            _ => panic!("expected handshake"),
        }
    }

    #[test]
    fn malformed_extension_mid_flow_is_rejected_not_panicking() {
        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        a.feed(&wavehand(2, 100)).unwrap();
        assert_eq!(a.state(), RendezvousHandshakeState::Attention);

        // A CONCLUSION whose extension section declares a block length far
        // larger than the bytes present.
        let bad = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 2,
            syn_cookie: 100,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        });
        let mut bad_bytes = alloc::vec![0u8; bad.serialized_len()];
        bad.serialize_into(&mut bad_bytes).unwrap();
        bad_bytes.extend_from_slice(&[0x00, 0x01, 0xFF, 0xFF]);
        assert!(matches!(
            a.feed_bytes(&bad_bytes),
            Err(Error::ExtensionOverrun { .. })
        ));
        assert_eq!(a.state(), RendezvousHandshakeState::Attention);
    }

    #[test]
    fn feed_before_start_is_out_of_sequence() {
        let mut r = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        assert!(matches!(
            r.feed(&wavehand(2, 100)),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
    }

    #[test]
    fn feed_rejects_non_handshake_packets_outside_recovery_case() {
        use crate::packet::misc::KeepAlivePacket;
        let mut r = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        r.start().unwrap();
        let ka = ControlPacket::KeepAlive(KeepAlivePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0),
            libsrt_pad: false,
        });
        assert!(matches!(
            r.feed(&ka),
            Err(Error::UnexpectedControlPacket { .. })
        ));
    }

    /// The state machine's internal invariants (a role is resolved before
    /// Attention/Initiated, the peer's HSREQ/HSRSP is known before Connected)
    /// are errors, not panics, if ever violated.
    #[test]
    fn broken_internal_invariants_are_errors_not_panics() {
        use crate::packet::{EncryptionField, HandshakeExtensionFlags, HandshakeExtensions};
        let hp = HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: 5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 2,
            syn_cookie: 0,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        };
        let mut r = RendezvousHandshake::new(
            1,
            5,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        assert!(matches!(
            r.on_attention(&hp),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
        assert!(matches!(
            r.on_initiated(&hp),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
        assert!(matches!(
            r.enter_connected(),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
    }

    fn ext_hs_msg() -> HsExtMessage {
        HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: crate::packet::HandshakeExtensionMessageFlags::new(0),
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        }
    }

    fn plain_handshake(
        handshake_type: HandshakeType,
        socket_id: u32,
        cookie: u32,
    ) -> ControlPacket<'static> {
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type,
            srt_socket_id: socket_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        })
    }

    fn conclusion_with_hs_ext(
        ext_type: ExtensionType,
        socket_id: u32,
        cookie: u32,
    ) -> ControlPacket<'static> {
        let contents = handshake_sm::ConclusionExtensionContents::new(ext_hs_msg(), None, None);
        let contents: &'static handshake_sm::ConclusionExtensionContents =
            alloc::boxed::Box::leak(alloc::boxed::Box::new(contents));
        let (extensions, ext_flags) = handshake_sm::build_conclusion_extensions(ext_type, contents);
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(ext_flags),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: socket_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions,
        })
    }

    fn sent_bytes(outputs: &[HandshakeOutput]) -> Vec<u8> {
        outputs
            .iter()
            .find_map(|o| match o {
                HandshakeOutput::Send(b) => Some(b.clone()),
                _ => None,
            })
            .expect("a Send output")
    }

    /// §4.3.2 serial-flow crossing: an Initiator still in Waving receives a
    /// CONCLUSION+HSRSP directly and completes.
    #[test]
    fn initiator_completes_from_a_crossing_conclusion_with_hsrsp() {
        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        let outputs = a
            .feed(&conclusion_with_hs_ext(ExtensionType::HsRsp, 2, 100))
            .unwrap();
        assert_eq!(a.role(), Some(RendezvousRole::Initiator));
        assert_eq!(a.state(), RendezvousHandshakeState::Connected);
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_))),
            "{outputs:?}"
        );
    }

    /// Attention + duplicate WAVEAHAND: resend the last message, no state
    /// change (neither table defines the duplicate).
    #[test]
    fn duplicate_wavehand_in_attention_is_resent() {
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        let first = b.feed(&wavehand(1, 500)).unwrap();
        let first_bytes = sent_bytes(&first);
        let again = b.feed(&wavehand(1, 500)).unwrap();
        assert_eq!(sent_bytes(&again), first_bytes);
        assert_eq!(b.state(), RendezvousHandshakeState::Attention);
    }

    /// Responder Attention + extension-less CONCLUSION: resend the empty
    /// CONCLUSION and stay in Attention (L2357-2360).
    #[test]
    fn responder_attention_without_extensions_resends_empty_conclusion() {
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        b.feed(&wavehand(1, 500)).unwrap();
        let outputs = b
            .feed(&plain_handshake(HandshakeType::Conclusion, 1, 500))
            .unwrap();
        let bytes = sent_bytes(&outputs);
        let ControlPacket::Handshake(hp) = ControlPacket::parse(&bytes).unwrap() else {
            panic!("expected handshake");
        };
        assert_eq!(hp.handshake_type, HandshakeType::Conclusion);
        assert_eq!(hp.extensions.iter().count(), 0);
        assert_eq!(b.state(), RendezvousHandshakeState::Attention);
        assert_eq!(b.role(), Some(RendezvousRole::Responder));
    }

    /// Responder Initiated + AGREEMENT: enter Connected and answer AGREEMENT.
    #[test]
    fn responder_initiated_agreement_connects() {
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        b.feed(&wavehand(1, 500)).unwrap();
        b.feed(&conclusion_with_hs_ext(ExtensionType::HsReq, 1, 500))
            .unwrap();
        assert_eq!(b.state(), RendezvousHandshakeState::Initiated);
        let outputs = b
            .feed(&plain_handshake(HandshakeType::Agreement, 1, 500))
            .unwrap();
        assert_eq!(b.state(), RendezvousHandshakeState::Connected);
        let bytes = sent_bytes(&outputs);
        let ControlPacket::Handshake(hp) = ControlPacket::parse(&bytes).unwrap() else {
            panic!("expected handshake");
        };
        assert_eq!(hp.handshake_type, HandshakeType::Agreement);
    }

    /// A Connected engine answers a repeated CONCLUSION with another
    /// AGREEMENT (recovery rule 4).
    #[test]
    fn connected_engine_answers_a_repeated_conclusion() {
        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        a.feed(&conclusion_with_hs_ext(ExtensionType::HsRsp, 2, 100))
            .unwrap();
        assert_eq!(a.state(), RendezvousHandshakeState::Connected);
        let outputs = a
            .feed(&plain_handshake(HandshakeType::Conclusion, 2, 100))
            .unwrap();
        let bytes = sent_bytes(&outputs);
        let ControlPacket::Handshake(hp) = ControlPacket::parse(&bytes).unwrap() else {
            panic!("expected handshake");
        };
        assert_eq!(hp.handshake_type, HandshakeType::Agreement);
        assert_eq!(a.state(), RendezvousHandshakeState::Connected);
    }

    /// `tick` resends the last message once the retransmit period has passed
    /// and times out after the retry budget.
    #[test]
    fn tick_retransmits_and_then_times_out() {
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server);
        let mut r = RendezvousHandshake::new(
            1,
            500,
            config.clone(),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let sent = r.start().unwrap();
        let outputs = r.tick(config.retransmit_after);
        assert_eq!(sent_bytes(&outputs), sent, "the WAVEAHAND is re-sent");
        for _ in 0..=config.max_retries {
            let _ = r.tick(config.retransmit_after);
        }
        assert_eq!(r.state(), RendezvousHandshakeState::TimedOut);
    }

    /// Recovery rule 3: only a Responder stuck in Initiated is promoted by a
    /// non-handshake packet or [`RendezvousHandshake::on_recovery_trigger`];
    /// an Initiator in the same state is an error, not a promotion.
    #[test]
    fn recovery_trigger_promotes_only_a_responder_in_initiated() {
        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        b.feed(&wavehand(1, 500)).unwrap();
        b.feed(&conclusion_with_hs_ext(ExtensionType::HsReq, 1, 500))
            .unwrap();
        assert_eq!(b.state(), RendezvousHandshakeState::Initiated);
        let outputs = b.on_recovery_trigger().unwrap();
        assert_eq!(b.state(), RendezvousHandshakeState::Connected);
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_)))
        );

        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        a.feed(&wavehand(2, 100)).unwrap();
        a.feed(&plain_handshake(HandshakeType::Conclusion, 2, 100))
            .unwrap();
        assert_eq!(a.state(), RendezvousHandshakeState::Initiated);
        assert!(a.on_recovery_trigger().unwrap().is_empty());
        assert_eq!(a.state(), RendezvousHandshakeState::Initiated);
    }

    #[test]
    fn recovery_feed_promotes_only_a_responder_in_initiated() {
        use crate::packet::misc::KeepAlivePacket;
        let keepalive = ControlPacket::KeepAlive(KeepAlivePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            libsrt_pad: false,
        });

        let mut b = RendezvousHandshake::new(
            2,
            100,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        b.start().unwrap();
        b.feed(&wavehand(1, 500)).unwrap();
        b.feed(&conclusion_with_hs_ext(ExtensionType::HsReq, 1, 500))
            .unwrap();
        let outputs = b.feed(&keepalive).unwrap();
        assert_eq!(b.state(), RendezvousHandshakeState::Connected);
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_)))
        );

        let mut a = RendezvousHandshake::new(
            1,
            500,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        a.start().unwrap();
        a.feed(&wavehand(2, 100)).unwrap();
        a.feed(&plain_handshake(HandshakeType::Conclusion, 2, 100))
            .unwrap();
        assert!(matches!(
            a.feed(&keepalive),
            Err(Error::UnexpectedControlPacket { .. })
        ));
        assert_eq!(a.state(), RendezvousHandshakeState::Initiated);
    }

    /// The libsrt-port tie-break across the sign boundary: the cases where
    /// the bit-31 test differs from an XOR of the sign bit.
    #[test]
    fn cookie_contest_signed_boundary_cases() {
        assert_eq!(cookie_contest(1, 0x8000_0000), RendezvousRole::Responder);
        assert_eq!(cookie_contest(0x8000_0000, 1), RendezvousRole::Initiator);
        assert_eq!(
            cookie_contest(0x7FFF_FFFF, 0x8000_0000),
            RendezvousRole::Responder
        );
        assert_eq!(
            cookie_contest(0x8000_0000, 0x7FFF_FFFF),
            RendezvousRole::Initiator
        );
        assert_eq!(cookie_contest(0x8000_0001, 1), RendezvousRole::Responder);
        assert_eq!(cookie_contest(1, 0x8000_0001), RendezvousRole::Initiator);
    }

    /// §3.2.1.1 (reused by §4.3.2): rendezvous flags are the intersection of
    /// both sides' advertised sets, exactly as in the Caller-Listener flow.
    #[test]
    fn negotiated_flags_are_the_intersection_of_both_sides() {
        use crate::packet::handshake::{
            HS_MSG_FLAG_REXMITFLG, HS_MSG_FLAG_TLPKTDROP, HS_MSG_FLAG_TSBPDRCV,
            HS_MSG_FLAG_TSBPDSND, HandshakeExtensionMessageFlags,
        };
        let local = HandshakeExtensionMessageFlags::new(
            HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TSBPDRCV | HS_MSG_FLAG_TLPKTDROP,
        );
        let peer = HandshakeExtensionMessageFlags::new(
            HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TSBPDRCV | HS_MSG_FLAG_REXMITFLG,
        );
        let config = HandshakeConfig {
            flags: local,
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let mut r = RendezvousHandshake::new(
            1,
            500,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        r.start().unwrap();
        r.role = Some(RendezvousRole::Initiator);
        r.peer_hs_msg = Some(HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: peer,
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        });
        r.peer_limits = Some((1500, 8192));
        assert_eq!(
            r.build_negotiated().expect("negotiated").flags,
            HandshakeExtensionMessageFlags::new(HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TSBPDRCV)
        );
    }

    #[test]
    fn state_and_role_labels_match_the_diagram() {
        assert_eq!(RendezvousHandshakeState::Idle.name(), "Idle");
        assert_eq!(RendezvousHandshakeState::Waving.name(), "Waving");
        assert_eq!(RendezvousHandshakeState::Attention.name(), "Attention");
        assert_eq!(RendezvousHandshakeState::Initiated.name(), "Initiated");
        assert_eq!(RendezvousHandshakeState::Connected.name(), "Connected");
        assert_eq!(RendezvousHandshakeState::Rejected.name(), "Rejected");
        assert_eq!(RendezvousHandshakeState::TimedOut.name(), "TimedOut");
        assert_eq!(RendezvousRole::Initiator.name(), "Initiator");
        assert_eq!(RendezvousRole::Responder.name(), "Responder");
    }
}

#[cfg(test)]
#[cfg(feature = "crypto")]
mod crypto_echo_tests {
    use super::super::*;
    #[cfg(feature = "crypto")]
    use crate::handshake_sm::{CryptoConfig, HANDSHAKE_VERSION_5};
    #[cfg(feature = "crypto")]
    use crate::packet::{
        ControlPacket, EncryptionField, ExtensionType, HandshakeExtensionFlags, HandshakePacket,
        HandshakeType, HsExtMessage, SocketId, SrtTimestamp,
    };
    #[cfg(feature = "crypto")]
    use core::time::Duration;

    #[cfg(feature = "crypto")]
    #[test]
    fn rendezvous_initiator_rejects_a_tampered_km_echo() {
        use crate::packet::{ControlPacket, EncryptionField};

        const PEER_A_SOCKET_ID: u32 = 0x1111_1111;
        const PEER_B_SOCKET_ID: u32 = 0x2222_2222;
        const PEER_A_COOKIE: u32 = 0xAAAA_0002;
        const PEER_B_COOKIE: u32 = 0x1111_0001;

        let passphrase = b"passphrase".to_vec();
        let crypto = CryptoConfig::new(
            passphrase.clone(),
            crate::key_schedule::KeySeed::new(vec![0x11u8; 32]).unwrap(),
        )
        .unwrap();
        let config_a = HandshakeConfig {
            encryption_field: EncryptionField::Aes128,
            crypto: Some(crypto.clone()),
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let config_b = HandshakeConfig {
            encryption_field: EncryptionField::Aes128,
            crypto: Some(crypto),
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };

        // Untampered run must complete.
        {
            let mut a = RendezvousHandshake::new(
                PEER_A_SOCKET_ID,
                PEER_A_COOKIE,
                config_a.clone(),
                crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
            );
            let mut b = RendezvousHandshake::new(
                PEER_B_SOCKET_ID,
                PEER_B_COOKIE,
                config_b.clone(),
                crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
            );
            let mut to_a = vec![b.start().expect("b start")];
            let mut to_b = vec![a.start().expect("a start")];
            for _ in 0..20 {
                if a.state() == RendezvousHandshakeState::Connected
                    && b.state() == RendezvousHandshakeState::Connected
                {
                    break;
                }
                let mut next_to_a = Vec::new();
                let mut next_to_b = Vec::new();
                for msg in to_a.drain(..) {
                    if a.state() == RendezvousHandshakeState::Rejected {
                        continue;
                    }
                    let pkt = ControlPacket::parse(&msg).expect("valid");
                    for out in a.feed(&pkt).expect("a.feed") {
                        if let HandshakeOutput::Send(bytes) = out {
                            next_to_b.push(bytes);
                        }
                    }
                }
                for msg in to_b.drain(..) {
                    let pkt = ControlPacket::parse(&msg).expect("valid");
                    for out in b.feed(&pkt).expect("b.feed") {
                        if let HandshakeOutput::Send(bytes) = out {
                            next_to_a.push(bytes);
                        }
                    }
                }
                to_a = next_to_a;
                to_b = next_to_b;
                if to_a.is_empty() && to_b.is_empty() {
                    break;
                }
            }
            assert_eq!(a.state(), RendezvousHandshakeState::Connected);
            assert_eq!(b.state(), RendezvousHandshakeState::Connected);
        }

        // Tampered run: flip a byte in the Responder's key-material echo.
        let mut a = RendezvousHandshake::new(
            PEER_A_SOCKET_ID,
            PEER_A_COOKIE,
            config_a,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let mut b = RendezvousHandshake::new(
            PEER_B_SOCKET_ID,
            PEER_B_COOKIE,
            config_b,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let mut to_a = vec![b.start().expect("b start")];
        let mut to_b = vec![a.start().expect("a start")];
        let mut tampered = false;
        let mut rejected = false;
        for _ in 0..20 {
            if rejected {
                break;
            }
            if a.state() == RendezvousHandshakeState::Connected
                && b.state() == RendezvousHandshakeState::Connected
            {
                break;
            }
            let mut next_to_a = Vec::new();
            let mut next_to_b = Vec::new();
            for msg in to_a.drain(..) {
                let pkt = ControlPacket::parse(&msg).expect("valid");
                for out in a.feed(&pkt).expect("a.feed") {
                    if let HandshakeOutput::Send(bytes) = out {
                        next_to_b.push(bytes);
                    }
                }
            }
            for msg in to_b.drain(..) {
                let mut msg = msg;
                if !tampered && msg.windows(2).any(|w| w == [0, 4]) {
                    if let Some(last) = msg.last_mut() {
                        *last ^= 0xFF;
                    }
                    tampered = true;
                }
                if b.state() == RendezvousHandshakeState::Rejected {
                    continue;
                }
                let pkt = ControlPacket::parse(&msg).expect("valid");
                for out in b.feed(&pkt).expect("b.feed") {
                    match out {
                        HandshakeOutput::Send(bytes) => next_to_a.push(bytes),
                        HandshakeOutput::Rejected(reason) => {
                            assert_eq!(reason, RejectionReason::BadSecret);
                            rejected = true;
                        }
                        _ => {}
                    }
                }
            }
            to_a = next_to_a;
            to_b = next_to_b;
            if to_a.is_empty() && to_b.is_empty() {
                break;
            }
        }
        assert!(tampered, "never found a key-material echo to tamper");
        assert!(rejected, "initiator did not reject the tampered echo");
        assert_eq!(b.state(), RendezvousHandshakeState::Rejected);
    }

    fn test_crypto() -> CryptoConfig {
        CryptoConfig::new(
            b"rendezvous-crypto-passphrase".to_vec(),
            crate::key_schedule::KeySeed::new(vec![0x11u8; 32]).unwrap(),
        )
        .unwrap()
    }

    /// The keys a test initiator derives: its configuration's seed and the nonce every test
    /// engine here is built with.
    fn test_keys(crypto: &CryptoConfig) -> crate::key_schedule::StreamKeys {
        crypto
            .connection_keys(
                EncryptionField::Aes128,
                &crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
            )
            .unwrap()
    }

    fn test_km(crypto: &CryptoConfig) -> Vec<u8> {
        handshake_sm::build_key_material_contents(crypto.passphrase(), &test_keys(crypto))
            .expect("key material")
    }

    fn test_hs_msg() -> HsExtMessage {
        HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: crate::packet::HandshakeExtensionMessageFlags::new(0),
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        }
    }

    fn crossing_conclusion(
        hs_msg: HsExtMessage,
        km: Option<Vec<u8>>,
        socket_id: u32,
        cookie: u32,
    ) -> ControlPacket<'static> {
        let mut contents = handshake_sm::ConclusionExtensionContents::new(hs_msg, None, None);
        if let Some(bytes) = km {
            contents.set_key_material(ExtensionType::KmRsp, bytes);
        }
        let contents: &'static handshake_sm::ConclusionExtensionContents =
            alloc::boxed::Box::leak(alloc::boxed::Box::new(contents));
        let (extensions, ext_flags) =
            handshake_sm::build_conclusion_extensions(ExtensionType::HsRsp, contents);
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::Aes128,
            extension_field: HandshakeExtensionFlags::new(ext_flags),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: socket_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions,
        })
    }

    fn crossing_initiator(crypto: Option<CryptoConfig>) -> RendezvousHandshake {
        let config = HandshakeConfig {
            encryption_field: EncryptionField::Aes128,
            crypto,
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let mut r = RendezvousHandshake::new(
            1,
            500,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        r.start().unwrap();
        r
    }

    /// The serial-crossing Initiator (Waving -> a CONCLUSION+HSRSP directly)
    /// verifies the Key Material echo before it may use the SEK.
    #[test]
    fn crossing_initiator_verifies_a_matching_km_echo() {
        let crypto = test_crypto();
        let km = test_km(&crypto);
        let keys = test_keys(&crypto);
        let mut r = crossing_initiator(Some(crypto.clone()));
        let outputs = r
            .feed(&crossing_conclusion(test_hs_msg(), Some(km), 2, 100))
            .expect("complete");
        assert_eq!(r.state(), RendezvousHandshakeState::Connected);
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_)))
        );
        let negotiated = r.negotiated().expect("negotiated");
        assert_eq!(
            negotiated.sek.as_ref().map(|s| &s[..]),
            Some(keys.sek.as_slice())
        );
        assert_eq!(negotiated.salt, Some(keys.salt));
    }

    #[test]
    fn crossing_initiator_rejects_a_tampered_km_echo() {
        let crypto = test_crypto();
        let mut km = test_km(&crypto);
        let last = km.len() - 1;
        km[last] ^= 0xFF;
        let mut r = crossing_initiator(Some(crypto));
        let outputs = r
            .feed(&crossing_conclusion(test_hs_msg(), Some(km), 2, 100))
            .expect("feed");
        assert!(
            outputs.contains(&HandshakeOutput::Rejected(RejectionReason::BadSecret)),
            "{outputs:?}"
        );
        assert_eq!(r.state(), RendezvousHandshakeState::Rejected);
    }

    #[test]
    fn crossing_initiator_without_crypto_rejects_a_km_echo() {
        let km = test_km(&test_crypto());
        let mut r = crossing_initiator(None);
        let outputs = r
            .feed(&crossing_conclusion(test_hs_msg(), Some(km), 2, 100))
            .expect("feed");
        assert!(
            outputs.contains(&HandshakeOutput::Rejected(RejectionReason::Unsecure)),
            "{outputs:?}"
        );
    }

    #[test]
    fn crossing_initiator_with_crypto_rejects_a_missing_km_echo() {
        let mut r = crossing_initiator(Some(test_crypto()));
        let outputs = r
            .feed(&crossing_conclusion(test_hs_msg(), None, 2, 100))
            .expect("feed");
        assert!(
            outputs.contains(&HandshakeOutput::Rejected(RejectionReason::Unsecure)),
            "{outputs:?}"
        );
    }

    /// SEK and Salt are only handed to a connection whose KM echo was
    /// verified (the `crypto_verified` conjunction).
    #[test]
    fn negotiated_secrets_require_a_verified_km_echo() {
        let crypto = test_crypto();
        let keys = test_keys(&crypto);
        let config = HandshakeConfig {
            encryption_field: EncryptionField::Aes128,
            crypto: Some(crypto.clone()),
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let mut r = RendezvousHandshake::new(
            1,
            500,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        r.start().unwrap();
        r.role = Some(RendezvousRole::Initiator);
        r.peer_hs_msg = Some(test_hs_msg());
        r.peer_limits = Some((1500, 8192));
        r.crypto_verified = false;
        let unverified = r.build_negotiated().expect("negotiated");
        assert!(unverified.sek.is_none());
        assert!(unverified.salt.is_none());

        r.crypto_verified = true;
        let verified = r.build_negotiated().expect("negotiated");
        assert_eq!(
            verified.sek.as_ref().map(|s| &s[..]),
            Some(keys.sek.as_slice())
        );
        assert_eq!(verified.salt, Some(keys.salt));
    }
}
