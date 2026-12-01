//! Shared types for the sans-IO HSv5 handshake state machine —
//! `draft-sharabayko-srt-01` §4.3 (Handshake Messages) / §4.3.1
//! (Caller-Listener Handshake).
//!
//! This module holds the pieces [`crate::caller::CallerHandshake`] and
//! [`crate::listener::ListenerHandshake`] share: the negotiation input
//! ([`HandshakeConfig`]), the negotiation output ([`NegotiatedParams`]), the
//! event type both engines emit ([`HandshakeOutput`]), and the Handshake
//! Rejection Reason codes (§4.3, Table 7) as a typed [`RejectionReason`].
//!
//! This module also holds the `crypto`-feature-gated §6.1.5 Key Material
//! Exchange helpers ([`CryptoConfig`], `build_key_material_extension`,
//! `recover_sek`, `verify_km_echo`) shared
//! by [`crate::caller::CallerHandshake`] / [`crate::listener::ListenerHandshake`]
//! — see [`CryptoConfig`]'s doc and `private/specs-verified/rules/srt-crypto.md`. Congestion
//! control beyond LiveCC packet pacing is an explicit follow-up — see the
//! crate root docs.

#[cfg(feature = "crypto")]
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::error::InvalidField;
use core::time::Duration;
#[cfg(feature = "crypto")]
use subtle::ConstantTimeEq;
#[cfg(feature = "crypto")]
use zeroize::Zeroize;

use crate::error::{Error, Result};
#[cfg(feature = "crypto")]
use crate::packet::KeyMaterial;
use crate::packet::handshake::{HS_EXT_FLAG_CONFIG, HS_EXT_FLAG_HSREQ};
#[cfg(feature = "crypto")]
use crate::packet::{Cipher, KmAuth, KmKeyFlag, StreamEncapsulation};
use crate::packet::{
    ControlPacket, EncryptionField, GroupMembershipExtension, HandshakeExtensionBlock,
    HandshakeExtensionMessageFlags, HandshakeExtensions, HandshakePacket, HandshakeType,
    HsExtMessage,
};

/// A base protocol version number of `4` — the value the Caller's INDUCTION
/// handshake MUST always carry (`draft-sharabayko-srt-01` §4.3.1.1), kept for
/// UDT compatibility.
pub const HANDSHAKE_VERSION_4: u32 = 4;
/// A base protocol version number of `5` — HSv5, used by every handshake
/// message from the Listener's INDUCTION response onward (§4.3.1.1/§4.3.1.2).
pub const HANDSHAKE_VERSION_5: u32 = 5;

/// The `Extension Field` value the Listener echoes on its INDUCTION response
/// so the Caller can recognise it as an SRT (not legacy UDT) party
/// (`draft-sharabayko-srt-01` §4.3.1.1: "SRT magic code 0x4A17").
pub const SRT_MAGIC_CODE: u16 = 0x4A17;

/// The `Extension Field` value the Caller sets on its very first INDUCTION
/// handshake (§4.3.1.1: "Extension Field: 2"). This is *not* the §3.2.1
/// Table 3 `Extension Flags` bitmask (whose `KMREQ` bit happens to share the
/// same numeric value) — it is a legacy UDT socket-type field (`UDT_DGRAM`)
/// carried over because the INDUCTION handshake is version-4-shaped for UDT
/// compatibility.
pub const INDUCTION_LEGACY_SOCKET_TYPE: u16 = 2;

/// The base wire value of the Handshake Rejection Reason codes
/// (`draft-sharabayko-srt-01` §4.3, Table 7): a rejected connection's
/// `Handshake Type` field carries `1000 + <code>`.
pub const REJECTION_CODE_BASE: u32 = 1000;

/// One past the largest `Handshake Type` value read as a rejection: libsrt's
/// request type is a signed 32-bit integer, so everything from `2^31` up is
/// the negative `URQ_*` range, never a rejection reason (see
/// [`RejectionReason::from_handshake_type`]).
pub const REJECTION_CODE_LIMIT: u32 = 0x8000_0000;

/// Handshake Rejection Reason (`draft-sharabayko-srt-01` §4.3, Table 7). Sent
/// in place of a normal `Handshake Type` value (`1000 + code`, decoded via
/// [`HandshakeType::Reserved`]) when a connection attempt is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RejectionReason {
    /// `1000`: unknown reason.
    Unknown,
    /// `1001`: system function error.
    System,
    /// `1002`: rejected by peer.
    Peer,
    /// `1003`: resource allocation problem.
    Resource,
    /// `1004`: incorrect data in handshake.
    Rogue,
    /// `1005`: listener's backlog exceeded.
    Backlog,
    /// `1006`: internal program error.
    Ipe,
    /// `1007`: socket is closing.
    Close,
    /// `1008`: peer is an older version than the agent's minimum.
    Version,
    /// `1009`: rendezvous cookie collision.
    RdvCookie,
    /// `1010`: wrong password.
    BadSecret,
    /// `1011`: password required or unexpected.
    Unsecure,
    /// `1012`: stream flag collision.
    MessageApi,
    /// `1013`: incompatible congestion-controller type.
    Congestion,
    /// `1014`: incompatible packet filter.
    Filter,
    /// `1015`: incompatible group.
    Group,
    /// A `1000 + code` value Table 7 does not define.
    Reserved(u32),
}

impl RejectionReason {
    /// Decode a Table 7 wire code (the value carried in `Handshake Type`,
    /// i.e. already `1000 + code`).
    pub fn from_bits(v: u32) -> Self {
        match v {
            1000 => RejectionReason::Unknown,
            1001 => RejectionReason::System,
            1002 => RejectionReason::Peer,
            1003 => RejectionReason::Resource,
            1004 => RejectionReason::Rogue,
            1005 => RejectionReason::Backlog,
            1006 => RejectionReason::Ipe,
            1007 => RejectionReason::Close,
            1008 => RejectionReason::Version,
            1009 => RejectionReason::RdvCookie,
            1010 => RejectionReason::BadSecret,
            1011 => RejectionReason::Unsecure,
            1012 => RejectionReason::MessageApi,
            1013 => RejectionReason::Congestion,
            1014 => RejectionReason::Filter,
            1015 => RejectionReason::Group,
            other => RejectionReason::Reserved(other),
        }
    }

    /// The wire code (`1000 + code`), as carried in `Handshake Type`.
    pub fn to_bits(self) -> u32 {
        match self {
            RejectionReason::Unknown => 1000,
            RejectionReason::System => 1001,
            RejectionReason::Peer => 1002,
            RejectionReason::Resource => 1003,
            RejectionReason::Rogue => 1004,
            RejectionReason::Backlog => 1005,
            RejectionReason::Ipe => 1006,
            RejectionReason::Close => 1007,
            RejectionReason::Version => 1008,
            RejectionReason::RdvCookie => 1009,
            RejectionReason::BadSecret => 1010,
            RejectionReason::Unsecure => 1011,
            RejectionReason::MessageApi => 1012,
            RejectionReason::Congestion => 1013,
            RejectionReason::Filter => 1014,
            RejectionReason::Group => 1015,
            RejectionReason::Reserved(v) => v,
        }
    }

    /// Spec label (Table 7).
    pub fn name(&self) -> &'static str {
        match self {
            RejectionReason::Unknown => "REJ_UNKNOWN",
            RejectionReason::System => "REJ_SYSTEM",
            RejectionReason::Peer => "REJ_PEER",
            RejectionReason::Resource => "REJ_RESOURCE",
            RejectionReason::Rogue => "REJ_ROGUE",
            RejectionReason::Backlog => "REJ_BACKLOG",
            RejectionReason::Ipe => "REJ_IPE",
            RejectionReason::Close => "REJ_CLOSE",
            RejectionReason::Version => "REJ_VERSION",
            RejectionReason::RdvCookie => "REJ_RDVCOOKIE",
            RejectionReason::BadSecret => "REJ_BADSECRET",
            RejectionReason::Unsecure => "REJ_UNSECURE",
            RejectionReason::MessageApi => "REJ_MESSAGEAPI",
            RejectionReason::Congestion => "REJ_CONGESTION",
            RejectionReason::Filter => "REJ_FILTER",
            RejectionReason::Group => "REJ_GROUP",
            RejectionReason::Reserved(_) => "reserved",
        }
    }

    /// Recover the [`RejectionReason`] a peer sent back as a `Handshake
    /// Type`, or `None` if `ht` is a normal (non-rejection) handshake type.
    ///
    /// Only `1000..`[`REJECTION_CODE_LIMIT`] is a rejection: libsrt carries the
    /// handshake request type as a *signed* 32-bit integer whose negative
    /// values (the `URQ_*` family, e.g. `CONCLUSION` = -1 = `0xFFFF_FFFF`)
    /// are handshake types, not reasons, so an undefined value such as
    /// `0xFFFF_FFFC` is not a rejection.
    pub fn from_handshake_type(ht: HandshakeType) -> Option<Self> {
        match ht {
            HandshakeType::Reserved(v)
                if (REJECTION_CODE_BASE..REJECTION_CODE_LIMIT).contains(&v) =>
            {
                Some(RejectionReason::from_bits(v))
            }
            _ => None,
        }
    }

    /// Encode as the `Handshake Type` value a rejection packet carries.
    pub fn to_handshake_type(self) -> HandshakeType {
        HandshakeType::from_bits(self.to_bits())
    }
}

broadcast_core::impl_spec_display!(RejectionReason, Reserved);

/// Opt-in §6 payload-encryption config for one side of a Caller-Listener
/// handshake (`draft-sharabayko-srt-01` §6.1.5, Key Material Exchange —
/// curated at `private/specs-verified/rules/srt-crypto.md`). `None` on
/// [`HandshakeConfig::crypto`] (the default) disables the encryption path
/// entirely: no Key Material extension is sent, and a peer that sends one
/// unexpectedly is rejected ([`RejectionReason::Unsecure`]).
///
/// This crate's sans-IO core never reads OS randomness — the same design
/// choice as [`derive_cookie`]'s caller-supplied `time_bucket`/`secret`
/// inputs, or [`crate::io`]'s OS-random SYN Cookie key.
/// [`Self::salt`] and, on the initiator, [`Self::sek`] must be freshly
/// generated by the caller/driver (e.g. a `tokio` adapter with access to a
/// real CSPRNG) for **every new connection** (§6.2.1: `Salt = PRNG(128)`,
/// `SEK = PRNG(KLen)`) and never reused across connections.
///
/// # Secret hygiene (issue #1142)
/// The passphrase and SEK never appear in [`core::fmt::Debug`] output (it
/// prints only their lengths), [`PartialEq`] compares them in constant time,
/// and dropping a `CryptoConfig` (or calling [`Zeroize::zeroize`]) wipes them.
#[cfg(feature = "crypto")]
#[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
#[derive(Clone)]
#[non_exhaustive]
pub struct CryptoConfig {
    /// The pre-shared secret (§6.1.4). Must be identical on both peers, or
    /// the responder's KEK derivation recovers the wrong SEK and the RFC
    /// 3394 wrap's integrity check fails
    /// ([`RejectionReason::BadSecret`] on the Listener side).
    pub passphrase: Vec<u8>,
    /// A fresh, cryptographically random 128-bit Salt for **this
    /// connection** (§6.2.1: `Salt = PRNG(128)`). See the struct doc for why
    /// this crate does not generate it internally.
    pub salt: [u8; crate::crypto::SALT_LEN],
    /// This side's plaintext Stream Encrypting Key. **Only meaningful on the
    /// connection initiator** (the Caller — §6.1.5: "sent by the connection
    /// initiator ... to the responder"). Must be a fresh, cryptographically
    /// random 16/24/32-byte value (§6.2.1: `SEK = PRNG(KLen)`) matching
    /// [`HandshakeConfig::encryption_field`]'s advertised cipher. Ignored on
    /// the Listener/responder side (which instead recovers the SEK by
    /// unwrapping the initiator's Key Material) — may be left empty there.
    pub sek: Vec<u8>,
}

#[cfg(feature = "crypto")]
impl core::fmt::Debug for CryptoConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CryptoConfig")
            .field(
                "passphrase",
                &format_args!("<redacted, {} bytes>", self.passphrase.len()),
            )
            .field(
                "salt",
                &format_args!("<redacted, {} bytes>", self.salt.len()),
            )
            .field("sek", &format_args!("<redacted, {} bytes>", self.sek.len()))
            .finish()
    }
}

#[cfg(feature = "crypto")]
impl PartialEq for CryptoConfig {
    /// Constant-time in the secret contents (the lengths are not secret).
    fn eq(&self, other: &Self) -> bool {
        let passphrase = self
            .passphrase
            .as_slice()
            .ct_eq(other.passphrase.as_slice());
        let salt = self.salt.as_slice().ct_eq(other.salt.as_slice());
        let sek = self.sek.as_slice().ct_eq(other.sek.as_slice());
        bool::from(passphrase & salt & sek)
    }
}

#[cfg(feature = "crypto")]
impl Zeroize for CryptoConfig {
    fn zeroize(&mut self) {
        self.passphrase.zeroize();
        self.salt.zeroize();
        self.sek.zeroize();
    }
}

#[cfg(feature = "crypto")]
impl Drop for CryptoConfig {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[cfg(feature = "crypto")]
impl zeroize::ZeroizeOnDrop for CryptoConfig {}

#[cfg(feature = "crypto")]
impl CryptoConfig {
    /// Build the crypto parameters for one connection's handshake (encryption
    /// preamble §6.1). Every field is a secret or a per-connection nonce, so
    /// there is no `Default`; the caller supplies all three.
    #[must_use]
    pub fn new(passphrase: Vec<u8>, salt: [u8; crate::crypto::SALT_LEN], sek: Vec<u8>) -> Self {
        Self {
            passphrase,
            salt,
            sek,
        }
    }
}

/// Secret key bytes — a negotiated Stream Encrypting Key.
///
/// Derefs to `&[u8]` for use with [`crate::crypto::aes_ctr_apply`], but is
/// deliberately not a plain `Vec<u8>`: [`core::fmt::Debug`] prints only the
/// length, serde never serializes it (it is skipped where it is a field),
/// [`PartialEq`] is constant-time, and it is wiped when dropped (issue #1142).
#[cfg(feature = "crypto")]
#[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
#[derive(Clone)]
pub struct SecretBytes(Vec<u8>);

#[cfg(feature = "crypto")]
impl SecretBytes {
    /// Wrap `bytes`.
    pub fn new(bytes: Vec<u8>) -> Self {
        SecretBytes(bytes)
    }
}

#[cfg(feature = "crypto")]
impl From<Vec<u8>> for SecretBytes {
    fn from(bytes: Vec<u8>) -> Self {
        SecretBytes(bytes)
    }
}

#[cfg(feature = "crypto")]
impl core::ops::Deref for SecretBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(feature = "crypto")]
impl core::fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "SecretBytes(<redacted, {} bytes>)", self.0.len())
    }
}

#[cfg(feature = "crypto")]
impl PartialEq for SecretBytes {
    /// Constant-time in the contents (the length is not secret).
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.as_slice().ct_eq(other.0.as_slice()))
    }
}

#[cfg(feature = "crypto")]
impl Eq for SecretBytes {}

#[cfg(feature = "crypto")]
impl Zeroize for SecretBytes {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

#[cfg(feature = "crypto")]
impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.zeroize();
    }
}

#[cfg(feature = "crypto")]
impl zeroize::ZeroizeOnDrop for SecretBytes {}

/// Local configuration for one side of a Caller-Listener handshake — the
/// values *this* engine advertises (`draft-sharabayko-srt-01` §3.2.1,
/// §3.2.1.1, §3.2.1.3, §3.2.1.4).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HandshakeConfig {
    /// TSBPD delay this side requests, sent as both the Receiver and Sender
    /// TSBPD Delay of its Handshake Extension Message (§3.2.1.1, Figure 6),
    /// in whole milliseconds on the wire. The negotiated value is the greater
    /// of the two parties' requests (§4.3.1.2).
    pub latency: Duration,
    /// Maximum Transmission Unit Size (§3.2.1).
    pub mtu: u32,
    /// Maximum Flow Window Size (§3.2.1).
    pub max_flow_window_size: u32,
    /// Initial Packet Sequence Number this side will use for its first data
    /// packet (§3.2.1). No data plane exists yet in this crate; callers of a
    /// later data-plane PR are expected to set this to a real ISN.
    pub initial_seq_number: u32,
    /// The `SRT Version` this side reports in its Handshake Extension
    /// Message (`major * 0x10000 + minor * 0x100 + patch`, §3.2.1.1).
    pub srt_version: u32,
    /// `SRT Flags` this side advertises (§3.2.1.1.1, Table 6).
    pub flags: HandshakeExtensionMessageFlags,
    /// Advertised cipher family and block size (§3.2.1, Table 2). Actual
    /// key-wrap/unwrap crypto is an explicit follow-up; this field is
    /// negotiated but not acted on in this release.
    pub encryption_field: EncryptionField,
    /// Stream ID to advertise (Caller only — §3.2.1.3); `None` sends no
    /// Stream ID extension.
    pub stream_id: Option<String>,
    /// Group Membership to advertise (§3.2.1.4); `None` sends no Group
    /// extension.
    pub group: Option<GroupMembershipExtension>,
    /// This side's own IP address, reported in every outgoing handshake
    /// packet's `Peer IP Address` field (§3.2.1: "IPv4 or IPv6 address of
    /// the packet's *sender*" — despite the field's name, each party reports
    /// its own address, not its peer's).
    pub local_ip: [u32; IPV4_ADDR_WORDS],
    /// Longest silence from the peer before the last-sent handshake packet is
    /// retransmitted: a [`crate::caller::CallerHandshake::tick`] /
    /// [`crate::listener::ListenerHandshake::tick`] call is the caller's own
    /// time step, and the engine resends once that much of it has passed with
    /// no reply. No wall-clock lives in this crate.
    pub retransmit_after: Duration,
    /// Maximum number of retransmissions before the handshake gives up
    /// ([`HandshakeOutput::TimedOut`]).
    pub max_retries: u32,
    /// Opt-in §6 payload-encryption negotiation (`crypto` feature only).
    /// `None` (the default) means this side neither offers nor requires
    /// encryption. See [`CryptoConfig`] for the caller-supplied Salt/SEK
    /// contract.
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    pub crypto: Option<CryptoConfig>,
}

impl HandshakeConfig {
    /// Sets [`latency`](Self::latency).
    #[must_use]
    pub fn with_latency(mut self, latency: Duration) -> Self {
        self.latency = latency;
        self
    }

    /// Sets [`mtu`](Self::mtu).
    #[must_use]
    pub fn with_mtu(mut self, mtu: u32) -> Self {
        self.mtu = mtu;
        self
    }

    /// Sets [`max_flow_window_size`](Self::max_flow_window_size).
    #[must_use]
    pub fn with_max_flow_window_size(mut self, max_flow_window_size: u32) -> Self {
        self.max_flow_window_size = max_flow_window_size;
        self
    }

    /// Sets [`initial_seq_number`](Self::initial_seq_number).
    #[must_use]
    pub fn with_initial_seq_number(mut self, initial_seq_number: u32) -> Self {
        self.initial_seq_number = initial_seq_number;
        self
    }

    /// Sets [`srt_version`](Self::srt_version).
    #[must_use]
    pub fn with_srt_version(mut self, srt_version: u32) -> Self {
        self.srt_version = srt_version;
        self
    }

    /// Sets [`flags`](Self::flags).
    #[must_use]
    pub fn with_flags(mut self, flags: HandshakeExtensionMessageFlags) -> Self {
        self.flags = flags;
        self
    }

    /// Sets [`encryption_field`](Self::encryption_field).
    #[must_use]
    pub fn with_encryption_field(mut self, encryption_field: EncryptionField) -> Self {
        self.encryption_field = encryption_field;
        self
    }

    /// Sets [`stream_id`](Self::stream_id).
    #[must_use]
    pub fn with_stream_id(mut self, stream_id: Option<String>) -> Self {
        self.stream_id = stream_id;
        self
    }

    /// Sets [`group`](Self::group).
    #[must_use]
    pub fn with_group(mut self, group: Option<GroupMembershipExtension>) -> Self {
        self.group = group;
        self
    }

    /// Sets [`local_ip`](Self::local_ip).
    #[must_use]
    pub fn with_local_ip(mut self, local_ip: [u32; IPV4_ADDR_WORDS]) -> Self {
        self.local_ip = local_ip;
        self
    }

    /// Sets [`retransmit_after`](Self::retransmit_after).
    #[must_use]
    pub fn with_retransmit_after(mut self, retransmit_after: Duration) -> Self {
        self.retransmit_after = retransmit_after;
        self
    }

    /// Sets [`max_retries`](Self::max_retries).
    #[must_use]
    pub fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// Sets [`crypto`](Self::crypto).
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    #[must_use]
    pub fn with_crypto(mut self, crypto: Option<CryptoConfig>) -> Self {
        self.crypto = crypto;
        self
    }
}

/// The `SRT Version` this crate announces in its Handshake Extension Message (§3.2.1.1,
/// `major * 0x10000 + minor * 0x100 + patch`): 1.5.0, the protocol revision it implements.
const SRT_VERSION: u32 = 0x0105_0000;

/// Words in an IPv4 address as the handshake carries it (§3.2.1).
pub const IPV4_ADDR_WORDS: usize = 4;

/// Bytes in one SipHash input word, and in the SYN-cookie and listener-id
/// inputs, and the mask of the length byte SipHash's final block carries.
const SIPHASH_WORD_LEN: usize = 8;
const COOKIE_INPUT_LEN: usize = 12;
const LISTENER_INPUT_LEN: usize = 13;
const LENGTH_BYTE_MASK: usize = 0xFF;
/// Byte offset of the peer key and of the time bucket in the listener-id
/// input, which leads with a domain-separator byte.
const LISTENER_PEER_KEY_OFFSET: usize = 1;
const LISTENER_TIME_BUCKET_OFFSET: usize = 9;
/// Bits a `u128` secret's halves are split at.
const SECRET_SPLIT_SHIFT: u32 = 64;

impl HandshakeConfig {
    /// A configuration advertising `latency`, `mtu` and `max_flow_window_size`, retransmitting
    /// an unanswered handshake packet every `retransmit_after` and giving up after
    /// `max_retries` retransmissions. Every number is the caller's: the crate supplies none.
    /// The rest starts as this crate's feature set with no stream id, group or encryption.
    #[must_use]
    pub fn new(
        latency: Duration,
        mtu: u32,
        max_flow_window_size: u32,
        retransmit_after: Duration,
        max_retries: u32,
    ) -> Self {
        HandshakeConfig {
            latency,
            mtu,
            max_flow_window_size,
            initial_seq_number: 0,
            srt_version: SRT_VERSION,
            flags: HandshakeExtensionMessageFlags(
                crate::packet::handshake::HS_MSG_FLAG_TSBPDSND
                    | crate::packet::handshake::HS_MSG_FLAG_TSBPDRCV
                    | crate::packet::handshake::HS_MSG_FLAG_CRYPT
                    | crate::packet::handshake::HS_MSG_FLAG_TLPKTDROP
                    | crate::packet::handshake::HS_MSG_FLAG_PERIODICNAK
                    | crate::packet::handshake::HS_MSG_FLAG_REXMITFLG,
            ),
            encryption_field: EncryptionField::NoEncryption,
            stream_id: None,
            group: None,
            local_ip: [0, 0, 0, 0],
            retransmit_after,
            max_retries,
            #[cfg(feature = "crypto")]
            crypto: None,
        }
    }
}

/// The outcome of a Caller-Listener handshake, once both TSBPD delays and
/// flags have been reconciled per `draft-sharabayko-srt-01` §4.3.1.2 ("The
/// value for latency is always agreed to be the greater of those reported by
/// each party").
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NegotiatedParams {
    /// The negotiated base protocol version — always `5` (HSv5) for a
    /// completed handshake in this crate.
    pub version: u32,
    /// The flags both sides advertised, ANDed together (only mutually
    /// supported capabilities are considered agreed).
    pub flags: HandshakeExtensionMessageFlags,
    /// The agreed TSBPD latency, rounded down to the whole milliseconds the
    /// wire carries: the greater of this side's configured
    /// [`HandshakeConfig::latency`] and the peer's reported Receiver/Sender
    /// TSBPD Delay (§4.3.1.2).
    pub latency: Duration,
    /// This side's own SRT Socket ID.
    pub own_socket_id: u32,
    /// The peer's SRT Socket ID.
    pub peer_socket_id: u32,
    /// The agreed Maximum Transmission Unit Size (§3.2.1): the smaller of the
    /// two parties' advertised values, so neither is sent a datagram larger
    /// than it said it could carry.
    pub mtu: u32,
    /// The agreed Maximum Flow Window Size (§3.2.1): the smaller of the two
    /// parties' advertised values — how many packets may be unacknowledged in
    /// flight (the sender's window) and how far ahead of its ack point a
    /// receiver tracks (the receiver's window).
    pub max_flow_window_size: u32,
    /// The negotiated Stream ID (§3.2.1.3), if one was advertised.
    pub stream_id: Option<String>,
    /// The negotiated Group Membership (§3.2.1.4), if one was advertised.
    pub group: Option<GroupMembershipExtension>,
    /// The negotiated Stream Encrypting Key (§6.1.5), if
    /// [`HandshakeConfig::crypto`] was set on this side and the Key Material
    /// exchange succeeded. `None` if encryption was not negotiated.
    ///
    /// A [`SecretBytes`]: redacted in `Debug`, constant-time in `==`, wiped on
    /// drop, and never serialized.
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    #[cfg_attr(feature = "serde", serde(skip))]
    pub sek: Option<SecretBytes>,
    /// The Salt paired with [`Self::sek`] — both are required by
    /// [`crate::crypto::aes_ctr_apply`] to encrypt/decrypt a data packet's
    /// payload (§6.1.2/§6.2.2/§6.3.2).
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    pub salt: Option<[u8; crate::crypto::SALT_LEN]>,
}

/// An event produced by [`crate::caller::CallerHandshake::feed`] /
/// [`crate::caller::CallerHandshake::start`] /
/// [`crate::listener::ListenerHandshake::feed`] / either engine's `tick`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HandshakeOutput {
    /// Send these bytes (one serialized Handshake control packet, built from
    /// the existing [`crate::packet`] codecs) to the peer.
    Send(Vec<u8>),
    /// The handshake completed; here are the negotiated parameters.
    Connected(NegotiatedParams),
    /// The handshake was rejected — either the peer sent back an explicit
    /// [`RejectionReason`], or a local validation check failed (in which
    /// case a matching `Send` rejection packet is also emitted, in the same
    /// output batch, for the Listener side).
    Rejected(RejectionReason),
    /// No reply arrived after [`HandshakeConfig::max_retries`]
    /// retransmissions.
    TimedOut,
}

/// What a retransmit tick asks of the handshake machine that owns it.
pub(crate) enum RetransmitStep {
    Idle,
    Resend(Vec<u8>),
    TimedOut,
}

impl RetransmitStep {
    pub(crate) fn into_outputs(self) -> Vec<HandshakeOutput> {
        match self {
            Self::Idle => Vec::new(),
            Self::Resend(bytes) => vec![HandshakeOutput::Send(bytes)],
            Self::TimedOut => vec![HandshakeOutput::TimedOut],
        }
    }
}

/// The connection-relative wire timestamp (§3.2.1, microseconds since the
/// connection started) the handshake machines stamp on every packet they build.
/// The machines read no clock: the driver feeds the elapsed time in.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WireClock {
    us: u32,
}

impl WireClock {
    pub(crate) fn set(&mut self, elapsed: core::time::Duration) {
        self.us = crate::arq::duration_to_wire_us(elapsed);
    }

    pub(crate) fn now(&self) -> u32 {
        self.us
    }
}

/// The retransmit bookkeeping every handshake machine (caller, listener,
/// rendezvous) shares: the last packet sent, the caller's time advanced since
/// it was sent, and the retransmissions spent on it.
#[derive(Debug, Default)]
pub(crate) struct Retransmit {
    last_sent: Option<Vec<u8>>,
    silent: Duration,
    retries: u32,
}

impl Retransmit {
    pub(crate) fn remember(&mut self, bytes: &[u8]) {
        self.last_sent = Some(bytes.to_vec());
    }

    pub(crate) fn arm(&mut self, bytes: &[u8]) {
        self.remember(bytes);
        self.silent = Duration::ZERO;
    }

    pub(crate) fn arm_fresh(&mut self, bytes: &[u8]) {
        self.arm(bytes);
        self.retries = 0;
    }

    pub(crate) fn last_sent(&self) -> Option<&[u8]> {
        self.last_sent.as_deref()
    }

    /// Advance the caller's own clock by `elapsed` with no reply: once
    /// [`HandshakeConfig::retransmit_after`] has passed the last packet is
    /// resent, and once [`HandshakeConfig::max_retries`] resends are spent the
    /// handshake times out.
    pub(crate) fn tick(&mut self, elapsed: Duration, config: &HandshakeConfig) -> RetransmitStep {
        self.silent = self.silent.saturating_add(elapsed);
        if self.silent < config.retransmit_after {
            return RetransmitStep::Idle;
        }
        self.silent = Duration::ZERO;
        self.retries += 1;
        if self.retries > config.max_retries {
            return RetransmitStep::TimedOut;
        }
        self.last_sent
            .clone()
            .map_or(RetransmitStep::Idle, RetransmitStep::Resend)
    }
}

/// Serializes one [`HandshakePacket`] using the existing [`ControlPacket`]
/// codec — never hand-rolled.
pub(crate) fn build_bytes(hp: HandshakePacket<'_>) -> Result<Vec<u8>> {
    let pkt = ControlPacket::Handshake(hp);
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf)?;
    Ok(buf)
}

/// Builds the extensions payload for a CONCLUSION-phase handshake carrying a
/// Handshake Extension Message plus optional Stream ID / Group Membership,
/// returning `(bytes, Extension Field flags)`.
pub(crate) fn build_conclusion_extensions<'a>(
    hs_ext_type: crate::packet::ExtensionType,
    contents: &'a ConclusionExtensionContents,
) -> (HandshakeExtensions<'a>, u16) {
    let mut blocks = alloc::vec![HandshakeExtensionBlock {
        ext_type: hs_ext_type,
        contents: &contents.hs_msg,
    }];
    let mut ext_flags = HS_EXT_FLAG_HSREQ;
    if let Some(sid) = contents.stream_id.as_ref() {
        blocks.push(HandshakeExtensionBlock {
            ext_type: crate::packet::ExtensionType::Sid,
            contents: sid,
        });
        ext_flags |= HS_EXT_FLAG_CONFIG;
    }
    if let Some(group) = contents.group.as_ref() {
        blocks.push(HandshakeExtensionBlock {
            ext_type: crate::packet::ExtensionType::Group,
            contents: group,
        });
        ext_flags |= HS_EXT_FLAG_CONFIG;
    }
    if let Some((ext_type, km)) = contents.km.as_ref() {
        blocks.push(HandshakeExtensionBlock {
            ext_type: *ext_type,
            contents: km,
        });
        ext_flags |= crate::packet::handshake::HS_EXT_FLAG_KMREQ;
    }
    (HandshakeExtensions(blocks), ext_flags)
}

/// The extension contents a CONCLUSION carries, encoded once and owned by the
/// handshake that sends it (the packet borrows them).
pub(crate) struct ConclusionExtensionContents {
    hs_msg: Vec<u8>,
    stream_id: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
    km: Option<(crate::packet::ExtensionType, Vec<u8>)>,
}

impl ConclusionExtensionContents {
    /// Encode a Handshake Extension Message plus optional Stream ID and Group
    /// Membership (§3.2.1.1, §3.2.1.3, §3.2.1.4).
    pub(crate) fn new(
        hs_msg: HsExtMessage,
        stream_id: Option<&str>,
        group: Option<GroupMembershipExtension>,
    ) -> Self {
        use crate::packet::handshake::encode_stream_id;
        ConclusionExtensionContents {
            hs_msg: Vec::from(hs_msg.to_bytes()),
            stream_id: stream_id.map(encode_stream_id),
            group: group.map(|g| Vec::from(g.to_bytes())),
            km: None,
        }
    }

    /// Add an `SRT_CMD_KMREQ` Key Material message (§6.1.5) — the Caller's
    /// request, or the Listener's `SRT_CMD_KMRSP` echo.
    #[cfg(feature = "crypto")]
    pub(crate) fn set_key_material(
        &mut self,
        ext_type: crate::packet::ExtensionType,
        contents: Vec<u8>,
    ) {
        self.km = Some((ext_type, contents));
    }
}

/// A parsed peer extension payload relevant to the Caller-Listener handshake:
/// the mandatory Handshake Extension Message plus any optional Stream ID /
/// Group Membership / Key Material.
#[derive(Debug, Default)]
pub(crate) struct ParsedPeerExtensions<'a> {
    pub hs_msg: Option<HsExtMessage>,
    pub stream_id: Option<String>,
    pub group: Option<GroupMembershipExtension>,
    /// The Key Material extension (§3.2.1.2/§3.2.2, `SRT_CMD_KMREQ` on the
    /// Caller's CONCLUSION / `SRT_CMD_KMRSP` on the Listener's) — decoded
    /// regardless of the `crypto` feature (wire-structure decode only,
    /// [`KeyMaterial`] has no crypto dependency); only *acted on*
    /// (KEK derive/unwrap/wrap) when `crypto` is enabled, see
    /// [`crate::caller::CallerHandshake`]/[`crate::listener::ListenerHandshake`].
    #[cfg(feature = "crypto")]
    pub km: Option<KeyMaterial<'a>>,
    /// Keeps the `'a` lifetime parameter meaningful when the `crypto`
    /// feature (and with it, [`Self::km`]) is compiled out.
    #[cfg(not(feature = "crypto"))]
    _phantom: core::marker::PhantomData<&'a ()>,
}

/// Walks a handshake packet's extension blocks, decoding the ones this crate
/// understands. Returns [`Error::InvalidField`] (mapped by the caller to a
/// [`RejectionReason::Rogue`] rejection) on any decode failure, rather than
/// panicking — extension content is untrusted peer input.
pub(crate) fn parse_peer_extensions<'a>(
    hp: &HandshakePacket<'a>,
) -> Result<ParsedPeerExtensions<'a>> {
    use crate::packet::ExtensionType;

    let mut out = ParsedPeerExtensions::default();
    for block in hp.extensions.iter() {
        match block.ext_type {
            ExtensionType::HsReq | ExtensionType::HsRsp => {
                let msg = block.as_hs_ext_message().map_err(|_| {
                    Error::InvalidField(InvalidField {
                        field: "handshake extension message",
                        reason: "malformed HSREQ/HSRSP contents",
                    })
                })?;
                out.hs_msg = Some(msg);
            }
            ExtensionType::Sid => {
                let sid = block.as_stream_id().map_err(|_| {
                    Error::InvalidField(InvalidField {
                        field: "stream ID extension",
                        reason: "malformed or non-UTF-8 contents",
                    })
                })?;
                out.stream_id = Some(sid);
            }
            ExtensionType::Group => {
                let g = block.as_group_membership().map_err(|_| {
                    Error::InvalidField(InvalidField {
                        field: "group membership extension",
                        reason: "malformed contents",
                    })
                })?;
                out.group = Some(g);
            }
            #[cfg(feature = "crypto")]
            ExtensionType::KmReq | ExtensionType::KmRsp => {
                let km = block.as_key_material().map_err(|_| {
                    Error::InvalidField(InvalidField {
                        field: "key material extension",
                        reason: "malformed contents",
                    })
                })?;
                out.km = Some(km);
            }
            _ => {}
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// §6.1.5 Key Material Exchange — piggybacked on the CONCLUSION extensions.
// ---------------------------------------------------------------------------

/// Build the Key Material handshake extension block (`Extension Type` +
/// `Extension Length` + contents — ready to append after the mandatory
/// HSREQ block) offering `crypto.sek`, wrapped under a KEK derived from
/// `crypto.passphrase`/`crypto.salt` (`draft-sharabayko-srt-01` §6.1.5 "sent
/// by the connection initiator ... to the responder", §6.2.1's `Wrap =
/// AESkw(KEK, SEK)`). Always encodes `KK = Even` — this crate's convention
/// for the handshake-negotiated initial SEK; §6.1.6's odd/even alternation
/// only matters from the first KM Refresh onward (see [`crate::km_refresh`]).
#[cfg(feature = "crypto")]
pub(crate) fn build_key_material_extension(crypto: &CryptoConfig) -> Result<Vec<u8>> {
    let kek = crate::crypto::derive_kek(&crypto.passphrase, &crypto.salt, crypto.sek.len())?;
    let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &crypto.sek)?;
    let km = KeyMaterial {
        kk: KmKeyFlag::Even,
        keki: 0,
        cipher: Cipher::AesCtr,
        auth: KmAuth::None,
        se: StreamEncapsulation::MpegTsSrt,
        salt: &crypto.salt,
        icv,
        x_sek: &wrapped,
        o_sek: None,
    };
    let mut buf = alloc::vec![0u8; km.serialized_len()];
    km.serialize_into(&mut buf)?;
    crate::packet::handshake::build_extension_block(crate::packet::ExtensionType::KmReq, &buf)
}

/// The `SRT_CMD_KMREQ` Key Material message itself (§3.2.1.2/§3.2.2) —
/// [`build_key_material_extension`] without its block header, ready to be a
/// packet's extension contents.
#[cfg(feature = "crypto")]
pub(crate) fn build_key_material_contents(crypto: &CryptoConfig) -> Result<Vec<u8>> {
    let block = build_key_material_extension(crypto)?;
    Ok(block[crate::packet::handshake::HANDSHAKE_EXT_BLOCK_HEADER_LEN..].to_vec())
}

/// The `SRT_CMD_KMRSP` contents echoing a peer's Key Material message: its
/// own bytes when we have them (a parsed block), else a re-serialization of
/// the decoded message (§6.1.5).
#[cfg(feature = "crypto")]
pub(crate) fn echo_key_material_contents<'a>(
    hp: &'a HandshakePacket<'a>,
    km: &KeyMaterial<'_>,
) -> Result<Cow<'a, [u8]>> {
    for block in hp.extensions.iter() {
        if matches!(
            block.ext_type,
            crate::packet::ExtensionType::KmReq | crate::packet::ExtensionType::KmRsp
        ) {
            return Ok(Cow::Borrowed(block.contents));
        }
    }
    let mut contents = alloc::vec![0u8; km.serialized_len()];
    km.serialize_into(&mut contents)?;
    Ok(Cow::Owned(contents))
}

/// A recovered/negotiated `(SEK, Salt)` pair.
#[cfg(feature = "crypto")]
pub(crate) type RecoveredSek = (SecretBytes, [u8; crate::crypto::SALT_LEN]);

/// Recover the SEK a peer's Key Material offered, given this side's shared
/// passphrase (§6.1.5/§6.3.1: "the responder MUST know the passphrase ...
/// everything else needed is extracted from the Keying Material message").
/// Returns the recovered SEK bytes and the 16-byte Salt — both required by
/// [`crate::crypto::aes_ctr_apply`].
///
/// # Errors
/// [`Error::InvalidField`] if the Salt is not 16 bytes (the only Salt length
/// this crate's Key Material codec accepts); otherwise propagates
/// [`crate::crypto::unwrap_sek`]'s error (RFC 3394 wrap-integrity failure —
/// wrong passphrase, §6.1.5's "it does not have the SEK" case).
#[cfg(feature = "crypto")]
pub(crate) fn recover_sek(
    passphrase: &[u8],
    km: &KeyMaterial<'_>,
    kek_cache: &mut crate::crypto::KekCache,
) -> Result<RecoveredSek> {
    if km.salt.len() != crate::crypto::SALT_LEN {
        return Err(Error::InvalidField(InvalidField {
            field: "Key Material Salt",
            reason: "must be 16 bytes (the only Salt length this crate's codec accepts)",
        }));
    }
    let mut salt = [0u8; crate::crypto::SALT_LEN];
    salt.copy_from_slice(km.salt);
    let kek = kek_cache.derive(passphrase, &salt, km.x_sek.len())?;
    let sek = SecretBytes::new(crate::crypto::unwrap_sek(&kek, &km.icv, km.x_sek)?.to_vec());
    Ok((sek, salt))
}

/// Recover the `(even, odd, salt)` triple a `KK = Both` Key Material message
/// carries: §6.1.6 wraps `even SEK || odd SEK` as one RFC 3394 block under a
/// single ICV.
///
/// # Errors
/// [`Error::InvalidField`] if the message is not `KK = Both`, the Salt is not
/// 16 bytes, or the RFC 3394 integrity check fails.
#[cfg(feature = "link")]
pub(crate) fn recover_both_seks(
    passphrase: &[u8],
    km: &KeyMaterial<'_>,
    kek_cache: &mut crate::crypto::KekCache,
) -> Result<(SecretBytes, SecretBytes, [u8; crate::crypto::SALT_LEN])> {
    let Some(o_sek) = km.o_sek.filter(|_| km.kk == KmKeyFlag::Both) else {
        return Err(Error::InvalidField(InvalidField {
            field: "Key Material KK",
            reason: "expected both an even and an odd SEK",
        }));
    };
    if km.salt.len() != crate::crypto::SALT_LEN {
        return Err(Error::InvalidField(InvalidField {
            field: "Key Material Salt",
            reason: "must be 16 bytes (the only Salt length this crate's codec accepts)",
        }));
    }
    let mut salt = [0u8; crate::crypto::SALT_LEN];
    salt.copy_from_slice(km.salt);
    let kek = kek_cache.derive(passphrase, &salt, km.x_sek.len())?;
    let mut wrapped = Vec::with_capacity(km.x_sek.len() + o_sek.len());
    wrapped.extend_from_slice(km.x_sek);
    wrapped.extend_from_slice(o_sek);
    let keys = crate::crypto::unwrap_sek(&kek, &km.icv, &wrapped)?;
    let (even, odd) = keys.split_at(km.x_sek.len());
    Ok((
        SecretBytes::new(even.to_vec()),
        SecretBytes::new(odd.to_vec()),
        salt,
    ))
}

/// Verify a Listener's echoed Key Material matches what this Caller sent.
/// Recomputed deterministically from `crypto` (the same passphrase/salt/sek
/// always wraps to the same bytes, §6.2.1) rather than requiring the Caller
/// to keep the original wrap bytes around.
#[cfg(feature = "crypto")]
pub(crate) fn verify_km_echo(crypto: &CryptoConfig, echoed: &KeyMaterial<'_>) -> bool {
    let kek = match crate::crypto::derive_kek(&crypto.passphrase, &crypto.salt, crypto.sek.len()) {
        Ok(k) => k,
        Err(_) => return false,
    };
    let (icv, wrapped) = match crate::crypto::wrap_sek(&kek, &crypto.sek) {
        Ok(v) => v,
        Err(_) => return false,
    };
    // The wrapped key is derived from the secret: compare it in constant time.
    let salt = echoed.salt.ct_eq(crypto.salt.as_slice());
    let icv = echoed.icv.as_slice().ct_eq(icv.as_slice());
    let wrapped = echoed.x_sek.ct_eq(wrapped.as_slice());
    bool::from(salt & icv & wrapped)
}

/// The greater-of-both-parties TSBPD latency rule (§4.3.1.2), rounded down to
/// the whole milliseconds the wire carries.
pub(crate) fn negotiate_latency(local: Duration, peer_msg: &HsExtMessage) -> Duration {
    local
        .max(peer_msg.receiver_tsbpd_delay)
        .max(peer_msg.sender_tsbpd_delay)
}

/// SipHash-2-4 (Aumasson & Bernstein, "SipHash: a fast short-input PRF",
/// 2012): a keyed 64-bit pseudorandom function designed for exactly this use —
/// short inputs, an unpredictable key, an attacker who must not be able to
/// forge outputs. Verified against the paper's reference test vector in this
/// module's tests.
fn siphash24(k0: u64, k1: u64, data: &[u8]) -> u64 {
    // Compression rounds per message block and finalisation rounds: the "2-4"
    // of SipHash-2-4.
    const C_ROUNDS: usize = 2;
    const D_ROUNDS: usize = 4;
    // The four state words' initialisation constants (ASCII of
    // "somepseudorandomlygeneratedbytes"), per the SipHash paper.
    const INIT_V0: u64 = 0x736f_6d65_7073_6575;
    const INIT_V1: u64 = 0x646f_7261_6e64_6f6d;
    const INIT_V2: u64 = 0x6c79_6765_6e65_7261;
    const INIT_V3: u64 = 0x7465_6462_7974_6573;
    // XORed into `v2` before the finalisation rounds.
    const FINALIZATION_XOR: u64 = 0xFF;

    let mut v0 = k0 ^ INIT_V0;
    let mut v1 = k1 ^ INIT_V1;
    let mut v2 = k0 ^ INIT_V2;
    let mut v3 = k1 ^ INIT_V3;

    fn round(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13);
        *v1 ^= *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16);
        *v3 ^= *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21);
        *v3 ^= *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17);
        *v1 ^= *v2;
        *v2 = v2.rotate_left(32);
    }

    let mut chunks = data.chunks_exact(SIPHASH_WORD_LEN);
    for chunk in chunks.by_ref() {
        let mut word = [0u8; SIPHASH_WORD_LEN];
        word.copy_from_slice(chunk);
        let m = u64::from_le_bytes(word);
        v3 ^= m;
        for _ in 0..C_ROUNDS {
            round(&mut v0, &mut v1, &mut v2, &mut v3);
        }
        v0 ^= m;
    }
    // Final block: the remaining 0..=7 bytes, with the input length in the
    // top byte (modulo 256, as the reference does).
    let mut last = [0u8; SIPHASH_WORD_LEN];
    let rest = chunks.remainder();
    last[..rest.len()].copy_from_slice(rest);
    last[SIPHASH_WORD_LEN - 1] = u8::try_from(data.len() & LENGTH_BYTE_MASK).unwrap_or(0);
    let m = u64::from_le_bytes(last);
    v3 ^= m;
    for _ in 0..C_ROUNDS {
        round(&mut v0, &mut v1, &mut v2, &mut v3);
    }
    v0 ^= m;
    v2 ^= FINALIZATION_XOR;
    for _ in 0..D_ROUNDS {
        round(&mut v0, &mut v1, &mut v2, &mut v3);
    }
    v0 ^ v1 ^ v2 ^ v3
}

/// Derives a SYN Cookie from caller-supplied inputs (`draft-sharabayko-srt-01`
/// §4.3.1.1: "a cookie that is crafted based on host, port and current time
/// with 1 minute accuracy"). The draft specifies the semantic inputs, not a
/// wire algorithm; this crate's core never reads a clock, so `time_bucket`
/// (e.g. UNIX time / 60) must come from the caller/driver.
///
/// The cookie is the low 32 bits of **SipHash-2-4** over `peer_key ‖
/// time_bucket`, keyed by the 128-bit `secret` (SipHash's whole key, low half
/// as `k0`): a real keyed PRF, so a peer that sees cookies cannot predict or
/// forge the cookie for another `(peer, minute)` without the secret. It is
/// still *not* a message-authentication code of the handshake packet: the
/// cookie only proves the Caller received the INDUCTION response sent to its
/// address, and its 32 bits are a flood-protection token, not a long-lived
/// credential. `secret` must come from a CSPRNG and should be replaced
/// periodically (the tokio adapter's listener draws it from the OS and
/// rotates it every minute).
pub fn derive_cookie(peer_key: u64, time_bucket: u32, secret: u128) -> u32 {
    let mut input = [0u8; COOKIE_INPUT_LEN];
    input[..SIPHASH_WORD_LEN].copy_from_slice(&peer_key.to_le_bytes());
    input[SIPHASH_WORD_LEN..].copy_from_slice(&time_bucket.to_le_bytes());
    let k0 = u64::try_from(secret & u128::from(u64::MAX)).unwrap_or(0);
    let k1 = u64::try_from(secret >> SECRET_SPLIT_SHIFT).unwrap_or(0);
    let digest = siphash24(k0, k1, &input);
    // Keep the low 32 bits; `| 1` so it is never 0, never confused with "no
    // cookie yet".
    u32::try_from(digest & u64::from(u32::MAX)).unwrap_or(0) | 1
}

/// Domain separators for [`derive_listener_ids`], distinct from
/// [`derive_cookie`]'s input so a Caller that has seen its cookie cannot
/// compute the Listener's identifiers from it.
const SOCKET_ID_DOMAIN: u8 = 1;
const ISN_DOMAIN: u8 = 2;

/// The Listener's per-connection Socket ID and Initial Sequence Number for a
/// `(peer, time_bucket, secret)` whose cookie is [`derive_cookie`]'s output
/// for the same inputs: low 32 bits of the same keyed SipHash-2-4, over a
/// domain-separated input. A Listener that answers INDUCTION statelessly has
/// nowhere to store these, so the CONCLUSION-phase recomputation gets exactly
/// the values the INDUCTION response carried (#2820).
///
/// Like [`derive_cookie`], an implementation policy rather than a
/// transcription: `draft-sharabayko-srt-01` §4.3.1.1 states the cookie's
/// semantic inputs, not an algorithm, and does not say where a stateless
/// Listener should keep the identifiers it issued.
pub fn derive_listener_ids(peer_key: u64, time_bucket: u32, secret: u128) -> (u32, u32) {
    let k0 = u64::try_from(secret & u128::from(u64::MAX)).unwrap_or(0);
    let k1 = u64::try_from(secret >> SECRET_SPLIT_SHIFT).unwrap_or(0);
    let keyed = |domain: u8| {
        let mut input = [0u8; LISTENER_INPUT_LEN];
        input[0] = domain;
        input[LISTENER_PEER_KEY_OFFSET..LISTENER_PEER_KEY_OFFSET + SIPHASH_WORD_LEN]
            .copy_from_slice(&peer_key.to_le_bytes());
        input[LISTENER_TIME_BUCKET_OFFSET..].copy_from_slice(&time_bucket.to_le_bytes());
        u32::try_from(siphash24(k0, k1, &input) & u64::from(u32::MAX)).unwrap_or(0)
    };
    // Never 0: that value marks "no socket assigned" in this adapter.
    let socket_id = keyed(SOCKET_ID_DOMAIN) | 1;
    let initial_seq = keyed(ISN_DOMAIN) & crate::packet::SEQ_NUMBER_MASK;
    (socket_id, initial_seq)
}

#[cfg(test)]
impl Default for HandshakeConfig {
    fn default() -> Self {
        HandshakeConfig::new(
            Duration::from_millis(120),
            1500,
            8192,
            Duration::from_micros(83_333),
            12,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_reason_round_trips_table_7() {
        let all = [
            RejectionReason::Unknown,
            RejectionReason::System,
            RejectionReason::Peer,
            RejectionReason::Resource,
            RejectionReason::Rogue,
            RejectionReason::Backlog,
            RejectionReason::Ipe,
            RejectionReason::Close,
            RejectionReason::Version,
            RejectionReason::RdvCookie,
            RejectionReason::BadSecret,
            RejectionReason::Unsecure,
            RejectionReason::MessageApi,
            RejectionReason::Congestion,
            RejectionReason::Filter,
            RejectionReason::Group,
        ];
        for (i, r) in all.iter().enumerate() {
            assert_eq!(r.to_bits(), 1000 + i as u32);
            assert_eq!(RejectionReason::from_bits(r.to_bits()), *r);
            assert_eq!(
                RejectionReason::from_handshake_type(r.to_handshake_type()),
                Some(*r)
            );
        }
    }

    #[test]
    fn non_rejection_handshake_types_are_not_a_rejection() {
        for ht in [
            HandshakeType::Induction,
            HandshakeType::Conclusion,
            HandshakeType::Wavehand,
            HandshakeType::Agreement,
            HandshakeType::Done,
        ] {
            assert_eq!(RejectionReason::from_handshake_type(ht), None);
        }
    }

    #[test]
    fn derive_cookie_is_deterministic_and_nonzero() {
        let a = derive_cookie(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF);
        let b = derive_cookie(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF);
        assert_eq!(a, b);
        assert_ne!(a, 0);
        let c = derive_cookie(0x1234_5678_9ABC_DEF1, 12345, 0xDEAD_BEEF);
        assert_ne!(a, c);
    }

    /// #2820: the stateless INDUCTION's identifiers are stable for one
    /// `(peer, bucket, secret)`, in range, and neither one is the cookie a
    /// Caller has already seen.
    #[test]
    fn derive_listener_ids_is_stable_in_range_and_distinct_from_the_cookie() {
        let first = derive_listener_ids(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF);
        let again = derive_listener_ids(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF);
        assert_eq!(first, again);
        let (socket_id, initial_seq) = first;
        assert_ne!(socket_id, 0);
        assert!(initial_seq <= crate::packet::SEQ_NUMBER_MASK);
        assert_ne!(
            socket_id,
            derive_cookie(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF)
        );
        assert_ne!(
            first,
            derive_listener_ids(0x1234_5678_9ABC_DEF1, 12345, 0xDEAD_BEEF),
            "peer"
        );
        assert_ne!(
            first,
            derive_listener_ids(0x1234_5678_9ABC_DEF0, 12346, 0xDEAD_BEEF),
            "time bucket"
        );
        assert_ne!(
            first,
            derive_listener_ids(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEE0),
            "secret"
        );
    }

    /// r08-SRT-W14: only `1000..2^31` is a rejection. `0xFFFF_FFFC` (libsrt's
    /// negative URQ range) and `2^31` itself used to be reported as
    /// `Rejected(Reserved(..))`.
    #[test]
    fn only_the_positive_rejection_range_counts_as_a_rejection() {
        let is_rejection =
            |v: u32| RejectionReason::from_handshake_type(HandshakeType::from_bits(v)).is_some();
        assert!(!is_rejection(0xFFFF_FFFC));
        assert!(!is_rejection(0xFFFF_FFFE)); // AGREEMENT is its own type
        assert!(!is_rejection(REJECTION_CODE_LIMIT));
        assert!(!is_rejection(REJECTION_CODE_BASE - 1));
        assert!(is_rejection(REJECTION_CODE_BASE));
        assert!(is_rejection(REJECTION_CODE_LIMIT - 1));
        // A predefined reason, a reason the table does not define, and a
        // user-defined (2000+) reason all decode.
        assert_eq!(
            RejectionReason::from_handshake_type(HandshakeType::from_bits(1010)),
            Some(RejectionReason::BadSecret)
        );
        assert_eq!(
            RejectionReason::from_handshake_type(HandshakeType::from_bits(1500)),
            Some(RejectionReason::Reserved(1500))
        );
        assert_eq!(
            RejectionReason::from_handshake_type(HandshakeType::from_bits(2001)),
            Some(RejectionReason::Reserved(2001))
        );
    }

    /// r08-SRT-W7: the Caller's KMREQ carries `SE` = 2 (MPEG-TS/SRT), the
    /// value libsrt's `hcryptCtx_Rx_ParseKM` requires (`km_msg[SE] ==
    /// crypto->se`, `HCRYPT_SE_TSSRT`); `SE` = 0 is rejected as a bad KM.
    #[cfg(feature = "crypto")]
    #[test]
    fn caller_kmreq_declares_the_mpeg_ts_srt_encapsulation() {
        let crypto = CryptoConfig {
            passphrase: b"0123456789abcdef".to_vec(),
            salt: [0x33; crate::crypto::SALT_LEN],
            sek: alloc::vec![0x44; 16],
        };
        let ext = build_key_material_extension(&crypto).unwrap();
        // Extension block: type(16) length(16, words) then the KM message.
        let km = KeyMaterial::parse(&ext[4..]).unwrap();
        assert_eq!(km.se, StreamEncapsulation::MpegTsSrt);
        assert_eq!(km.se.to_bits(), 2);
        // Wire byte: word 2 of the KM is Cipher(8) Auth(8) SE(8) Resv2(8).
        assert_eq!(ext[4 + 10], 2);
    }

    /// The SipHash-2-4 reference vector from the paper's appendix: key
    /// `00 01 .. 0f`, input `00 01 .. 0e` (15 bytes), output `a129ca6149be45e5`.
    #[test]
    fn siphash24_matches_the_reference_vector() {
        let k0 = u64::from_le_bytes([0, 1, 2, 3, 4, 5, 6, 7]);
        let k1 = u64::from_le_bytes([8, 9, 10, 11, 12, 13, 14, 15]);
        let input: Vec<u8> = (0u8..15).collect();
        assert_eq!(siphash24(k0, k1, &input), 0xa129_ca61_49be_45e5);
        // And the empty input (a second reference value from the same table).
        assert_eq!(siphash24(k0, k1, &[]), 0x726f_db47_dd0e_0e31);
    }

    /// The cookie depends on every input, including the secret.
    #[test]
    fn derive_cookie_depends_on_secret_peer_and_time() {
        let base = derive_cookie(1, 2, 3);
        assert_ne!(base, derive_cookie(1, 2, 4), "secret");
        assert_ne!(base, derive_cookie(9, 2, 3), "peer");
        assert_ne!(base, derive_cookie(1, 9, 3), "time bucket");
        assert_eq!(base & 1, 1);
        // Pinned against an independent SipHash-2-4 implementation (Python,
        // checked against the same reference vector): fixes the input layout
        // (`peer_key` LE ‖ `time_bucket` LE) and the key split (low half k0).
        assert_eq!(
            derive_cookie(0x1234_5678_9ABC_DEF0, 12345, 0xDEAD_BEEF),
            0x5905_9ee9
        );
        assert_eq!(
            derive_cookie(
                0x1234_5678_9ABC_DEF0,
                12345,
                0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210
            ),
            0xec46_1e0b
        );
        // Both halves of the key matter.
        assert_ne!(
            derive_cookie(1, 2, 7),
            derive_cookie(1, 2, 7 | (1u128 << 64)),
            "the high key half must influence the cookie"
        );
    }

    // ---- #1142: secrets stay out of Debug / serde, are compared in constant
    // time and wiped on drop ------------------------------------------------

    /// A non-repeating pseudo-random run, so a needle cut from it cannot occur
    /// by chance in unrelated numbers.
    #[cfg(feature = "crypto")]
    fn distinctive(seed: u32, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                u8::try_from(x >> 24).unwrap()
            })
            .collect()
    }

    /// Every spelling a leak of the first six bytes of `bytes` could take.
    #[cfg(feature = "crypto")]
    fn needles(bytes: &[u8]) -> Vec<String> {
        let head = &bytes[..6];
        let dec = |sep: &str| {
            head.iter()
                .map(|b| alloc::format!("{b}"))
                .collect::<Vec<_>>()
                .join(sep)
        };
        alloc::vec![
            dec(", "),
            dec(","),
            head.iter()
                .map(|b| alloc::format!("{b:x}"))
                .collect::<Vec<_>>()
                .join(", "),
            head.iter().map(|b| alloc::format!("{b:02x}")).collect(),
        ]
    }

    #[cfg(feature = "crypto")]
    fn secret_config() -> CryptoConfig {
        CryptoConfig {
            passphrase: distinctive(1, 15),
            salt: distinctive(2, crate::crypto::SALT_LEN).try_into().unwrap(),
            sek: distinctive(3, 16),
        }
    }

    /// `{:?}` and `{:#?}` of a config (alone or inside a `HandshakeConfig`)
    /// carry no passphrase, salt or key bytes — only their lengths.
    #[cfg(feature = "crypto")]
    #[test]
    fn crypto_config_debug_never_shows_secret_bytes() {
        let config = HandshakeConfig {
            crypto: Some(secret_config()),
            ..HandshakeConfig::default()
        };
        for dump in [
            alloc::format!("{:?}", secret_config()),
            alloc::format!("{:#?}", secret_config()),
            alloc::format!("{:?}", config),
            alloc::format!("{:#?}", config),
            alloc::format!("{:x?}", config),
        ] {
            let secret = secret_config();
            for (name, bytes) in [
                ("passphrase", &secret.passphrase[..]),
                ("salt", &secret.salt[..]),
                ("sek", &secret.sek[..]),
            ] {
                for needle in needles(bytes) {
                    assert!(
                        !dump.contains(&needle),
                        "{name} leaked as {needle:?}: {dump}"
                    );
                }
            }
            assert!(dump.contains("redacted"), "{dump}");
        }
        assert!(alloc::format!("{:?}", secret_config()).contains("15 bytes"));
    }

    /// A negotiated key is redacted in `Debug` — also when it rides inside a
    /// [`HandshakeOutput`] — and is not serialized.
    #[cfg(feature = "crypto")]
    #[test]
    fn negotiated_sek_is_redacted_in_debug_and_absent_from_serde() {
        let sek_bytes = distinctive(9, 16);
        let params = NegotiatedParams {
            version: HANDSHAKE_VERSION_5,
            flags: HandshakeExtensionMessageFlags(0),
            latency: Duration::from_millis(120),
            own_socket_id: 1,
            peer_socket_id: 2,
            mtu: 1500,
            max_flow_window_size: 8192,
            stream_id: None,
            group: None,
            sek: Some(SecretBytes::new(sek_bytes.clone())),
            salt: Some([0x11; crate::crypto::SALT_LEN]),
        };
        for dump in [
            alloc::format!("{params:?}"),
            alloc::format!("{:#?}", HandshakeOutput::Connected(params.clone())),
            alloc::format!("{:x?}", HandshakeOutput::Connected(params.clone())),
        ] {
            for needle in needles(&sek_bytes) {
                assert!(!dump.contains(&needle), "SEK leaked as {needle:?}: {dump}");
            }
            assert!(dump.contains("redacted"), "{dump}");
        }
        #[cfg(feature = "serde")]
        {
            let json = serde_json::to_string(&params).expect("serialize");
            assert!(!json.contains("sek"), "the SEK was serialized: {json}");
            for needle in needles(&sek_bytes) {
                assert!(!json.contains(&needle), "SEK leaked as {needle:?}: {json}");
            }
        }
    }

    /// Secret comparison and wiping: `==` distinguishes contents (and
    /// lengths) correctly through the constant-time path, and `zeroize`
    /// clears the key and the passphrase.
    #[cfg(feature = "crypto")]
    #[test]
    fn secrets_compare_correctly_and_wipe_on_zeroize() {
        let a = SecretBytes::new(alloc::vec![1, 2, 3, 4]);
        assert!(a == SecretBytes::new(alloc::vec![1, 2, 3, 4]));
        assert!(a != SecretBytes::new(alloc::vec![1, 2, 3, 5]));
        assert!(a != SecretBytes::new(alloc::vec![1, 2, 3]));
        assert_eq!(&*a, &[1u8, 2, 3, 4][..]);

        let mut sek = SecretBytes::new(alloc::vec![9; 16]);
        sek.zeroize();
        assert!(sek.is_empty(), "zeroize must clear the key");

        let mut config = secret_config();
        assert!(config == secret_config());
        let mut other = secret_config();
        other.sek[0] ^= 1;
        assert!(config != other);
        config.zeroize();
        assert!(config.passphrase.is_empty() && config.sek.is_empty());
        assert_eq!(config.salt, [0u8; crate::crypto::SALT_LEN]);
    }

    /// Compile-time guard: both secret holders wipe themselves on drop.
    #[cfg(feature = "crypto")]
    #[test]
    fn secret_holders_are_zeroize_on_drop() {
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<CryptoConfig>();
        assert_zeroize_on_drop::<SecretBytes>();
    }

    #[test]
    fn config_builders_store_each_field() {
        use crate::packet::HandshakeExtensionMessageFlags;
        let flags = HandshakeExtensionMessageFlags(0x0000_0023);
        let config = HandshakeConfig::default()
            .with_srt_version(0x0105_0003)
            .with_flags(flags)
            .with_local_ip([1, 2, 3, 4])
            .with_retransmit_after(Duration::from_millis(7))
            .with_max_retries(3);
        assert_eq!(config.srt_version, 0x0105_0003);
        assert_eq!(config.flags, flags);
        assert_eq!(config.local_ip, [1, 2, 3, 4]);
        assert_eq!(config.retransmit_after, Duration::from_millis(7));
        assert_eq!(config.max_retries, 3);
    }

    fn example_hs_msg() -> HsExtMessage {
        HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: crate::packet::HandshakeExtensionMessageFlags(0),
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        }
    }

    #[test]
    fn conclusion_extension_flags_advertise_a_present_stream_id() {
        use crate::packet::handshake::HS_EXT_FLAG_CONFIG;
        let contents = ConclusionExtensionContents::new(example_hs_msg(), Some("sid"), None);
        let (_, flags) =
            build_conclusion_extensions(crate::packet::ExtensionType::HsReq, &contents);
        assert_eq!(flags & HS_EXT_FLAG_CONFIG, HS_EXT_FLAG_CONFIG);
    }

    #[test]
    fn conclusion_extension_flags_advertise_a_present_group() {
        use crate::packet::handshake::HS_EXT_FLAG_CONFIG;
        use crate::packet::{GroupFlags, GroupMembershipExtension, GroupType};
        let group = GroupMembershipExtension {
            group_id: 7,
            group_type: GroupType::from_bits(0),
            flags: GroupFlags(0),
            weight: 0,
        };
        let contents = ConclusionExtensionContents::new(example_hs_msg(), None, Some(group));
        let (_, flags) =
            build_conclusion_extensions(crate::packet::ExtensionType::HsReq, &contents);
        assert_eq!(flags & HS_EXT_FLAG_CONFIG, HS_EXT_FLAG_CONFIG);
    }

    #[test]
    fn arm_fresh_resets_the_retry_budget_and_the_silence() {
        let config = HandshakeConfig::default();
        let mut retransmit = Retransmit::default();
        retransmit.arm_fresh(b"packet");
        assert!(matches!(
            retransmit.tick(config.retransmit_after - Duration::from_micros(1), &config),
            RetransmitStep::Idle
        ));
        for _ in 0..=config.max_retries {
            let _ = retransmit.tick(config.retransmit_after, &config);
        }
        assert!(matches!(
            retransmit.tick(config.retransmit_after, &config),
            RetransmitStep::TimedOut
        ));
        retransmit.arm_fresh(b"packet");
        assert!(
            matches!(
                retransmit.tick(config.retransmit_after, &config),
                RetransmitStep::Resend(ref bytes) if bytes.as_slice() == b"packet"
            ),
            "arm_fresh must restore the retry budget and resend"
        );
    }

    #[test]
    fn rejection_reason_labels_match_table_7() {
        let cases: &[(RejectionReason, &str)] = &[
            (RejectionReason::Unknown, "REJ_UNKNOWN"),
            (RejectionReason::System, "REJ_SYSTEM"),
            (RejectionReason::Peer, "REJ_PEER"),
            (RejectionReason::Resource, "REJ_RESOURCE"),
            (RejectionReason::Rogue, "REJ_ROGUE"),
            (RejectionReason::Backlog, "REJ_BACKLOG"),
            (RejectionReason::Ipe, "REJ_IPE"),
            (RejectionReason::Close, "REJ_CLOSE"),
            (RejectionReason::Version, "REJ_VERSION"),
            (RejectionReason::RdvCookie, "REJ_RDVCOOKIE"),
            (RejectionReason::BadSecret, "REJ_BADSECRET"),
            (RejectionReason::Unsecure, "REJ_UNSECURE"),
            (RejectionReason::MessageApi, "REJ_MESSAGEAPI"),
            (RejectionReason::Congestion, "REJ_CONGESTION"),
            (RejectionReason::Filter, "REJ_FILTER"),
            (RejectionReason::Group, "REJ_GROUP"),
        ];
        for &(reason, label) in cases {
            assert_eq!(reason.name(), label);
        }
        assert_eq!(RejectionReason::Reserved(1500).name(), "reserved");
    }

    /// A secret's two 64-bit halves must both feed the keyed hash: secrets
    /// that differ only in the high half (or only in the low half) must not
    /// derive the same cookie or listener identifiers.
    #[test]
    fn cookie_and_listener_ids_use_both_halves_of_the_secret() {
        const LOW: u128 = 0x1111_2222_3333_4444;
        let a = LOW | (u128::from(0xAAAA_BBBB_CCCC_DDDDu64) << 64);
        let high_differs = LOW | (u128::from(0xAAAA_BBBB_CCCC_EEEEu64) << 64);
        let low_differs =
            u128::from(0x1111_2222_3333_5555u64) | (u128::from(0xAAAA_BBBB_CCCC_DDDDu64) << 64);
        assert_ne!(derive_cookie(7, 9, a), derive_cookie(7, 9, high_differs));
        assert_ne!(
            derive_listener_ids(7, 9, a),
            derive_listener_ids(7, 9, high_differs)
        );
        assert_ne!(derive_cookie(7, 9, a), derive_cookie(7, 9, low_differs));
        assert_ne!(
            derive_listener_ids(7, 9, a),
            derive_listener_ids(7, 9, low_differs)
        );
    }
}
