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
use sha2::{Digest, Sha256};
#[cfg(feature = "crypto")]
use subtle::ConstantTimeEq;
#[cfg(feature = "crypto")]
use zeroize::Zeroize;

use crate::error::{Error, Result};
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
/// choice as `cookie::derive_cookie`'s caller-supplied `time_bucket`/`secret`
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

/// Fewest bytes of caller entropy a per-connection key derivation may use: a shorter seed would
/// let the publicly derived Salt/SEK be enumerated.
#[cfg(feature = "crypto")]
pub const MIN_KEY_SEED_LEN: usize = 16;
/// Width of a derived value: a SHA-256 digest.
#[cfg(feature = "crypto")]
pub const KEY_SEED_DERIVATION_LEN: usize = 32;

#[cfg(feature = "crypto")]
const SALT_LABEL: &[u8] = b"srt-salt";
#[cfg(feature = "crypto")]
const SEK_LABEL: &[u8] = b"srt-sek";

/// One value `seed` derives for `connection` under `label`: the digest of the seed, the label and
/// the connection number. The seed is secret; the digest is the connection's Salt/SEK material.
#[cfg(feature = "crypto")]
fn derive_key_material(
    seed: &[u8],
    label: &[u8],
    connection: u64,
) -> [u8; KEY_SEED_DERIVATION_LEN] {
    let mut hash = Sha256::new();
    hash.update(seed);
    hash.update(label);
    hash.update(connection.to_be_bytes());
    hash.finalize().into()
}

/// Fresh Salt and SEK for one connection, derived from the caller's secret `seed` and the
/// connection number. `encryption_field` names the cipher and therefore the SEK length.
/// Never reuse one `(seed, connection)` pair: the derived AES-CTR keystream would repeat.
///
/// # Errors
/// [`Error::SeedTooShort`] when `seed` is shorter than [`MIN_KEY_SEED_LEN`], and
/// [`Error::InvalidConfig`] when the passphrase is empty.
#[cfg(feature = "crypto")]
pub fn derive_connection_keys(
    passphrase: Vec<u8>,
    encryption_field: EncryptionField,
    seed: &[u8],
    connection: u64,
) -> Result<CryptoConfig> {
    if seed.len() < MIN_KEY_SEED_LEN {
        return Err(Error::SeedTooShort {
            len: seed.len(),
            min: MIN_KEY_SEED_LEN,
        });
    }
    if passphrase.is_empty() {
        return Err(Error::InvalidConfig {
            field: "handshake.crypto.passphrase",
            rule: "a passphrase must not be empty",
        });
    }
    let key_len = match encryption_field {
        EncryptionField::Aes192 => 24,
        EncryptionField::Aes256 => 32,
        EncryptionField::Aes128 => 16,
        EncryptionField::NoEncryption | EncryptionField::Reserved(_) => {
            return Err(Error::InvalidConfig {
                field: "handshake.encryption_field",
                rule: "key material requires an advertised AES cipher",
            });
        }
    };
    let mut salt = [0u8; crate::crypto::SALT_LEN];
    salt.copy_from_slice(
        &derive_key_material(seed, SALT_LABEL, connection)[..crate::crypto::SALT_LEN],
    );
    let sek = derive_key_material(seed, SEK_LABEL, connection)[..key_len].to_vec();
    Ok(CryptoConfig::new(passphrase, salt, sek))
}

/// Secret entropy a listener/rendezvous/tokio connection derives its per-connection Salt and SEK
/// from. Set with [`HandshakeConfig::with_crypto_seed`] instead of supplying raw key material.
#[cfg(feature = "crypto")]
#[derive(Clone)]
pub struct CryptoSeed {
    pub(crate) passphrase: Vec<u8>,
    pub(crate) seed: Vec<u8>,
}

#[cfg(feature = "crypto")]
impl core::fmt::Debug for CryptoSeed {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("CryptoSeed")
            .field("passphrase", &"<redacted>")
            .field("seed", &"<redacted>")
            .finish()
    }
}

#[cfg(feature = "crypto")]
impl PartialEq for CryptoSeed {
    fn eq(&self, other: &Self) -> bool {
        bool::from(
            self.passphrase
                .as_slice()
                .ct_eq(other.passphrase.as_slice())
                & self.seed.as_slice().ct_eq(other.seed.as_slice()),
        )
    }
}

#[cfg(feature = "crypto")]
impl Eq for CryptoSeed {}

#[cfg(feature = "crypto")]
impl Drop for CryptoSeed {
    fn drop(&mut self) {
        self.passphrase.zeroize();
        self.seed.zeroize();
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
    /// Secret seed for per-connection Salt/SEK derivation on listener, rendezvous and tokio paths.
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    pub(crate) crypto_seed: Option<CryptoSeed>,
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

    /// Re-derive this connection's key material from the stored seed. Every listener, rendezvous
    /// and tokio connection gets its own `connection` number, so a shared config never repeats
    /// a Salt/SEK pair.
    #[cfg(all(feature = "crypto", feature = "tokio"))]
    pub(crate) fn with_derived_connection_keys(&self, connection: u64) -> Result<Self> {
        let mut derived = self.clone();
        let Some(seed) = self.crypto_seed.as_ref() else {
            return Ok(derived);
        };
        derived.crypto = Some(derive_connection_keys(
            seed.passphrase.clone(),
            self.encryption_field,
            &seed.seed,
            connection,
        )?);
        Ok(derived)
    }

    /// Sets [`crypto`](Self::crypto).
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    #[must_use]
    pub fn with_crypto(mut self, crypto: Option<CryptoConfig>) -> Self {
        self.crypto = crypto;
        self
    }

    /// Set per-connection key material from the caller's secret `seed` and `connection` number.
    /// The library derives a fresh Salt and SEK from them (reusing the caller path's derivation),
    /// so a caller that reuses one config across connections cannot repeat the AES-CTR keystream.
    ///
    /// The raw [`Self::crypto`] fields are replaced with the derived material.
    ///
    /// # Errors
    /// [`Error::SeedTooShort`] for a seed below [`MIN_KEY_SEED_LEN`], empty included, and
    /// [`Error::InvalidConfig`] for an empty passphrase or no advertised AES cipher.
    #[cfg(feature = "crypto")]
    #[cfg_attr(docsrs, doc(cfg(feature = "crypto")))]
    pub fn with_crypto_seed(
        mut self,
        passphrase: Vec<u8>,
        seed: Vec<u8>,
        connection: u64,
    ) -> Result<Self> {
        let derived =
            derive_connection_keys(passphrase.clone(), self.encryption_field, &seed, connection)?;
        self.crypto = Some(derived);
        self.crypto_seed = Some(CryptoSeed { passphrase, seed });
        Ok(self)
    }
}

/// The `SRT Version` this crate announces in its Handshake Extension Message (§3.2.1.1,
/// `major * 0x10000 + minor * 0x100 + patch`): 1.5.0, the protocol revision it implements.
const SRT_VERSION: u32 = 0x0105_0000;

/// Words in an IPv4 address as the handshake carries it (§3.2.1).
pub const IPV4_ADDR_WORDS: usize = 4;

impl HandshakeConfig {
    /// A configuration advertising `latency`, `mtu` and `max_flow_window_size`, retransmitting
    /// an unanswered handshake packet every `retransmit_after` and giving up after
    /// `max_retries` retransmissions. Every number is the caller's: the crate supplies none.
    /// The rest starts as this crate's feature set with no stream id, group or encryption.
    #[must_use]
    pub(crate) fn new(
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
            flags: HandshakeExtensionMessageFlags::new(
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
            #[cfg(feature = "crypto")]
            crypto_seed: None,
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
    pub(crate) km: Option<KeyMaterial<'a>>,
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
                    Error::InvalidField(InvalidField::new(
                        "handshake extension message",
                        "malformed HSREQ/HSRSP contents",
                    ))
                })?;
                out.hs_msg = Some(msg);
            }
            ExtensionType::Sid => {
                let sid = block.as_stream_id().map_err(|_| {
                    Error::InvalidField(InvalidField::new(
                        "stream ID extension",
                        "malformed or non-UTF-8 contents",
                    ))
                })?;
                out.stream_id = Some(sid);
            }
            ExtensionType::Group => {
                let g = block.as_group_membership().map_err(|_| {
                    Error::InvalidField(InvalidField::new(
                        "group membership extension",
                        "malformed contents",
                    ))
                })?;
                out.group = Some(g);
            }
            ExtensionType::KmReq | ExtensionType::KmRsp => {
                let km = block.as_key_material().map_err(|_| {
                    Error::InvalidField(InvalidField::new(
                        "key material extension",
                        "malformed contents",
                    ))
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
        return Err(Error::InvalidField(InvalidField::new(
            "Key Material Salt",
            "must be 16 bytes (the only Salt length this crate's codec accepts)",
        )));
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
        return Err(Error::InvalidField(InvalidField::new(
            "Key Material KK",
            "expected both an even and an odd SEK",
        )));
    };
    if km.salt.len() != crate::crypto::SALT_LEN {
        return Err(Error::InvalidField(InvalidField::new(
            "Key Material Salt",
            "must be 16 bytes (the only Salt length this crate's codec accepts)",
        )));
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
    /// value a real SRT listener requires: it rejects `SE` = 0 as a bad KM
    /// (`tests/it/libsrt_crypto_interop.rs`).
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
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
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
            flags: HandshakeExtensionMessageFlags::new(0),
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
        let flags = HandshakeExtensionMessageFlags::new(0x0000_0023);
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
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
            srt_flags: crate::packet::HandshakeExtensionMessageFlags::new(0),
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
            flags: GroupFlags::new(0),
            weight: 0,
        };
        let contents = ConclusionExtensionContents::new(example_hs_msg(), None, Some(group));
        let (_, flags) =
            build_conclusion_extensions(crate::packet::ExtensionType::HsReq, &contents);
        assert_eq!(flags & HS_EXT_FLAG_CONFIG, HS_EXT_FLAG_CONFIG);
    }

    #[test]
    fn arm_fresh_resets_the_retry_budget_and_the_silence() {
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server);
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
}
