//! [`MediaTransport`] — see the `media` module doc for the full picture.

use broadcast_core::stage;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use broadcast_core::{Parse, Serialize};
use bytes::{Bytes, BytesMut};
use rtc_dtls::config::{ClientAuthType, ConfigBuilder, HandshakeConfig, VerifyPeerCertificateFn};
use rtc_dtls::crypto::Certificate;
use rtc_dtls::crypto_provider::{RTCCryptoProvider, default_provider};
use rtc_dtls::endpoint::{Endpoint as DtlsEndpoint, EndpointEvent};
use rtc_dtls::extension::extension_use_srtp::SrtpProtectionProfile;
use rtc_ice::agent::agent_config::AgentConfig;
use rtc_ice::agent::{Agent as IceAgent, Event as IceAgentEvent};
use rtc_ice::candidate::candidate_host::CandidateHostConfig;
use rtc_ice::candidate::candidate_server_reflexive::CandidateServerReflexiveConfig;
use rtc_ice::candidate::{CandidateConfig, CandidateType, unmarshal_candidate};
use rtc_ice::mdns::MulticastDnsMode;
use rtc_shared::error::Error as SharedError;
use rtc_shared::{EcnCodepoint, TaggedBytesMut, TransportContext, TransportProtocol};
use rtc_srtp::context::Context as SrtpContext;
use rtc_srtp::option::{srtcp_replay_protection, srtp_replay_protection};
use rtc_srtp::protection_profile::ProtectionProfile;
use rtc_stun::attributes::ATTR_USERNAME;
use rtc_stun::integrity::MessageIntegrity;
use rtc_stun::message::{CLASS_REQUEST, METHOD_BINDING, Message};
use rtc_stun::textattrs::TextAttribute;
use sansio::Protocol;
use sdp_types::{Attribute, Fingerprint, HashFunc, Session, TypedAttribute};
use sha2::{Digest, Sha256};

use crate::Error;
use crate::error::MediaError;
use crate::media::gather::StunGather;

// ---------------------------------------------------------------------------
// Demux constants — see the `media` module doc for the RFC 5764 §5.1.2 /
// RFC 5761 §4 citations these encode.
// ---------------------------------------------------------------------------

/// RFC 5764 §5.1.2: a first byte of 0 or 1 is STUN.
pub(super) const DEMUX_STUN_MAX: u8 = 1;
/// RFC 5764 §5.1.2: a first byte of 20-63 (inclusive) is DTLS.
const DEMUX_DTLS_MIN: u8 = 20;
const DEMUX_DTLS_MAX: u8 = 63;
/// RFC 5764 §5.1.2: a first byte of 128-191 (inclusive) is RTP or RTCP.
const DEMUX_RTP_MIN: u8 = 128;
const DEMUX_RTP_MAX: u8 = 191;
/// RFC 5761 §4: RTCP packet types occupy `[192, 223]` today, with `[224,
/// 254]` reserved as a SHOULD-only-when-exhausted fallback band for future
/// IANA allocations — see the `media` module doc and
/// `private/specs-verified/ietf/webrtc-runtime/rfc5761-rtcp-mux.md` §3 for the full citation. This range is
/// widened to include `[224, 254]` (issue #948 item 3): a legitimately
/// registered future RTCP packet type in that band would otherwise be
/// silently misclassified as RTP by [`is_rtcp_packet_type`].
///
/// `[1, 191]` (the *other* SHOULD-only-when-exhausted band RFC 5761 §4
/// names) is deliberately **not** folded in here: unlike `[224, 254]`, that
/// range fully overlaps the RTP marker-bit-clear byte value (`M=0` ⇒
/// `byte1 == PT`, `PT` in `0..=127`), so treating it as RTCP would
/// misclassify essentially all unmarked RTP traffic — a live break, not a
/// theoretical one.
///
/// `[224, 254]` was tried and REVERTED. RFC 5761 §4 does list it as a valid
/// RTCP band, but it is a "SHOULD only be used when other values have been
/// exhausted" last resort with nothing registered in it — while the aliasing
/// it collides with is ubiquitous. A dynamic RTP payload type in `96..=126`
/// with the marker bit set produces `byte1` in `224..=254`: e.g. Opus at
/// PT 111 with `M=1` is `0x80 | 111 = 239`. That is the exact packet shape
/// this crate has verified decrypting from a real browser, and widening the
/// range routed it to `decrypt_rtcp`, breaking it.
///
/// So the demux deliberately covers `[192, 223]` only: the band where RTCP is
/// actually assigned, and the one RFC 5761 §4 protects by forbidding RTP
/// payload types `64..=95`. An RTCP type in `[224, 254]` would be
/// misclassified — accepted, because none exists and the alternative breaks
/// live traffic.
const RTCP_MUX_TYPE_MIN: u8 = 192;
const RTCP_MUX_TYPE_MAX: u8 = 223;

/// RFC 5761 §4: true if `byte1` (the second octet of a packet already known
/// to be in the RTP/RTCP-multiplexed SRTP/SRTCP band, see [`DEMUX_RTP_MIN`]/
/// [`DEMUX_RTP_MAX`]) falls in the range reserved for RTCP packet types
/// rather than an RTP marker-bit + payload-type byte.
fn is_rtcp_packet_type(byte1: u8) -> bool {
    (RTCP_MUX_TYPE_MIN..=RTCP_MUX_TYPE_MAX).contains(&byte1)
}

/// The SRTP protection profile this transport offers in its DTLS handshake
/// (RFC 5764 §4.1.2): `SRTP_AES128_CM_HMAC_SHA1_80`, the one profile every
/// WebRTC implementation is required to support (see
/// `rtc_srtp::protection_profile::ProtectionProfile::Aes128CmHmacSha1_80`'s
/// own doc). Not configurable in this cut — see [`MediaTransportConfig`].
const OFFERED_SRTP_PROFILE: SrtpProtectionProfile =
    SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_80;

/// The label used to export SRTP keying material from a completed DTLS
/// handshake (RFC 5764 §4.2).
const SRTP_KEYING_MATERIAL_LABEL: &str = "EXTRACTOR-dtls_srtp";
/// Keying-material blocks exported per association: one per direction
/// (client-to-server, server-to-client), RFC 5764 §4.2.
const KEYING_MATERIAL_DIRECTIONS: usize = 2;

// ---------------------------------------------------------------------------
// SDP certificate fingerprint (RFC 8122 §5) — the identity WebRTC actually
// authenticates peers with, in place of a CA chain (RFC 5764 §5 "Identity
// Checks"). See the `media` module doc.
// ---------------------------------------------------------------------------

/// The hash-function token for the SHA-256 fingerprint (RFC 8122 §5,
/// RFC 8827 §5). SHA-256 is the one mandatory-to-implement algorithm
/// (RFC 8827 §6.5), so it is the only token accepted here.
const FINGERPRINT_HASH_TOKEN: &str = "sha-256";

/// The SHA-256 digest length in bytes — also the number of colon-separated
/// hex bytes an `a=fingerprint:sha-256` value carries (RFC 8122 §5).
const FINGERPRINT_LEN: usize = 32;

/// The recommended cap on the number of remote ICE candidates one
/// [`MediaTransport`] admits (RFC 8445 §6.1.2.4-6.1.2.5: 100 candidate pairs
/// per checklist set, "specifically to bound" the amplification-style issue
/// in §19.5.1). The spec requires this limit be configurable, so it is not
/// hardcoded: it is only the default a caller passes as
/// [`MediaTransportBounds::max_remote_candidates`]. `rtc-ice` 0.20.0 has no
/// pair cap of its own, so it is enforced here on remote candidates instead:
/// since local candidates are the small, fixed set this crate gathers per
/// transport (host + at most one server-reflexive candidate), bounding
/// remote candidates bounds the pair count too.
pub const MAX_REMOTE_CANDIDATES: usize = 100;

/// The smallest SRTP/SRTCP replay window a receiver may use: RFC 3711 §3.3.2
/// says the window size MUST be at least 64
/// (`private/specs-verified/ietf/webrtc-runtime/rfc3711-srtp.md` §4). A larger
/// window is the caller's choice, through [`MediaTransportBounds::replay_window`].
pub const MIN_REPLAY_WINDOW: usize = 64;

/// Parses an SDP `a=fingerprint` attribute *value* (`"sha-256 AB:CD:…"`,
/// RFC 8122 §5) into its raw digest, through `sdp-types`'s typed
/// [`Fingerprint`]: the hash-function token (case-insensitive, and only
/// SHA-256 is accepted — it is mandatory per RFC 8827 §6.5), then a
/// case-insensitive hex digest that must decode to exactly 32 bytes. (The typed
/// parser also accepts the digest without colons.) Anything else is an `Err`
/// describing why.
fn parse_fingerprint_value(value: &str) -> Result<[u8; FINGERPRINT_LEN], String> {
    let fp: Fingerprint = value
        .trim()
        .parse()
        .map_err(|e| format!("remote_fingerprint {value:?}: {e}"))?;
    if fp.hash_func != HashFunc::Sha256 {
        return Err(format!(
            "remote_fingerprint {value:?} must use the {FINGERPRINT_HASH_TOKEN} hash function \
             (RFC 8122 §5, RFC 8827 §6.5)"
        ));
    }
    <[u8; FINGERPRINT_LEN]>::try_from(fp.fingerprint.as_slice()).map_err(|_| {
        format!(
            "remote_fingerprint digest must be exactly {FINGERPRINT_LEN} bytes, got {}",
            fp.fingerprint.len()
        )
    })
}

/// Equality of two digests in constant time (`subtle::ConstantTimeEq`), so the
/// time taken cannot reveal how many leading bytes of a guess were right. The
/// lengths are not secret.
fn digests_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(subtle::ConstantTimeEq::ct_eq(a, b))
}

/// True iff `peer_certs` is non-empty and the SHA-256 of its leaf
/// certificate (`peer_certs[0]`, RFC 8122 §4: the fingerprint is of the
/// leaf, the chain follows it) equals `expected`. An empty list fails —
/// there is nothing to authenticate against.
fn peer_cert_fingerprint_ok(peer_certs: &[Vec<u8>], expected: &[u8; FINGERPRINT_LEN]) -> bool {
    peer_certs
        .first()
        .is_some_and(|leaf| digests_equal(&Sha256::digest(leaf), expected))
}

/// Read the remote SDP's DTLS certificate fingerprint: the value of its
/// first `a=fingerprint:` attribute (RFC 8122 §5), e.g. `"sha-256 AB:CD:…"`,
/// returned in the normalised text form of `sdp-types`'s typed
/// [`Fingerprint`] (lower-case hash token, upper-case colon-hex digest).
///
/// The SDP is parsed with [`Session::parse`], so it must be a well-formed
/// session description (`v=`, `o=`, `s=`, `t=`). Media-level sections are
/// searched before session-level: a bundled offer signals the fingerprint per
/// `m=` section and those are the ones a peer actually commits to, so the first
/// media section carrying one wins when both exist (the attribute is legal at
/// either level, RFC 8866 §5.13). Returns `None` when the text is not an SDP,
/// or carries no parseable `a=fingerprint` anywhere — callers must then reject
/// the session rather than build a transport that could never be verified.
/// Pair with [`MediaTransportConfig::remote_fingerprint`], which validates the
/// returned value's shape at construction time.
pub fn parse_remote_fingerprint(sdp: &str) -> Option<String> {
    /// The first `a=fingerprint` of an attribute list: `None` when the list has
    /// none, `Some(None)` when it has one that does not parse. The value is
    /// trimmed first (SDP producers do emit a trailing space, which the typed
    /// parser would reject).
    fn first_fingerprint(attributes: &[Attribute]) -> Option<Option<Fingerprint>> {
        attributes
            .iter()
            .find(|a| {
                a.attribute
                    .eq_ignore_ascii_case(<Fingerprint as TypedAttribute>::NAME)
            })
            .map(|a| a.value.as_deref().and_then(|v| v.trim().parse().ok()))
    }
    let session = Session::parse(sdp.as_bytes()).ok()?;
    // The first level that CARRIES a fingerprint decides: a malformed one is
    // not skipped in favour of a later (session-level) value the peer did not
    // put in that section.
    let level = session
        .medias
        .iter()
        .find_map(|m| first_fingerprint(&m.attributes))
        .or_else(|| first_fingerprint(&session.attributes))?;
    Some(level?.to_string())
}

/// The `stun:` URL of a STUN server address (RFC 7064 §3.1): an IPv6 host is
/// bracketed, the port is always explicit.
fn stun_url(server: SocketAddr) -> String {
    let host = match server.ip() {
        std::net::IpAddr::V4(a) => url::Host::<String>::Ipv4(a),
        std::net::IpAddr::V6(a) => url::Host::<String>::Ipv6(a),
    };
    format!("stun:{host}:{}", server.port())
}

// ---------------------------------------------------------------------------
// Key lifetime / rekey (issue #948 item 3) — RFC 3711 §8.2/§9.2, RFC 5764
// §4.4/§5.2. See the `media` module doc's "Key lifetime and rekey" section
// for the full picture, including the one place this deliberately falls
// short of §5.2's illustrative in-band-renegotiation text (this crate uses
// §4.4's own "a new DTLS session SHOULD be used" mechanism instead —
// `rtc-dtls` 0.20.0 exposes no API for the former).
// ---------------------------------------------------------------------------

/// RFC 3711 §8.2's Key Management Parameters table lists two *separate*
/// per-master-key packet-count limits: `SRTP-packets-max-lifetime = 2^48`
/// and `SRTCP-packets-max-lifetime = 2^31`. §9.2 ("Key Usage") explains why
/// only one of them needs tracking in practice when (as here, the default
/// per §4.3) SRTP and SRTCP session keys share one master key:
///
/// > when 2^48 SRTP packets or 2^31 SRTCP packets have been secured with
/// > the same key (whichever occurs before), the key management MUST be
/// > called to provide new master key(s) (previously stored and used keys
/// > MUST NOT be used again), or the session MUST be terminated.
///
/// i.e. the *binding* limit is `min(2^48, 2^31) == 2^31`, always. This
/// crate applies that single 2^31 figure as [`MediaTransport::needs_rekey`]'s
/// trigger for both the RTP and RTCP packet counters — exact for RTCP,
/// conservative for RTP (whose own bound is the looser 2^48, never actually
/// reached first per §9.2's own worked example). RFC 5764 §4.4 ("Key Usage
/// Limitations") names this same figure `maximum_lifetime` and points at its
/// own §4.1.2 protection-profile table (`private/specs-verified/ietf/webrtc-runtime/rfc5764-dtls-srtp.md` §2.1),
/// which independently tabulates 2^31 as "max lifetime" for every profile it
/// defines, including [`OFFERED_SRTP_PROFILE`].
const MAXIMUM_LIFETIME_PACKETS: u64 = 1 << 31;

/// RFC 5764 §5.2 ("Rehandshake and Rekey"):
///
/// > Because of packet reordering, packets protected by the previous set
/// > of keys can appear on the wire after the handshake has completed. To
/// > compensate for this fact, receivers SHOULD maintain both sets of keys
/// > for some time in order to be able to decrypt and verify older
/// > packets. The keys should be maintained for the duration of the
/// > maximum segment lifetime (MSL).
///
/// RFC 5764 does not itself give MSL a numeric value. This crate uses the
/// same 2-minute figure RFC 793 §3.3 assumes for TCP's own MSL — the
/// conventional reading of "MSL" industry-wide when the citing spec (as
/// here) doesn't repeat the number.
const RETIRED_KEY_RETENTION: Duration = Duration::from_secs(120);

/// True once `count` has reached [`MAXIMUM_LIFETIME_PACKETS`] — pulled out
/// of [`MediaTransport::needs_rekey`] as a pure function so a test can hit
/// the exact boundary without actually sending two billion packets.
fn exceeds_maximum_lifetime(count: u64) -> bool {
    count >= MAXIMUM_LIFETIME_PACKETS
}

/// The DTLS-SRTP "setup" role (RFC 8842 §4.1, obsoleting RFC 4145 §5): which
/// side of the DTLS handshake a peer takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetupRole {
    /// This side is the DTLS client (`a=setup:active`).
    Active,
    /// This side is the DTLS server (`a=setup:passive`).
    Passive,
    /// Either role is acceptable. Valid only in an SDP *offer*'s `a=setup`
    /// value (RFC 8842 §4.1) — never a value [`MediaTransport`] can
    /// actually be built with (see [`MediaTransport::new`]).
    ActPass,
}

impl SetupRole {
    /// The SDP `a=setup` attribute token (RFC 8842 §4.1).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Passive => "passive",
            Self::ActPass => "actpass",
        }
    }
}

broadcast_core::impl_spec_display!(SetupRole);

/// Configuration for a [`MediaTransport`].
///
/// SDP parsing/generation is out of scope for this crate (see the `media`
/// module doc): every field is a value the caller already pulled out of a
/// negotiated SDP offer/answer.
#[derive(Clone)]
#[non_exhaustive]
pub struct MediaTransportConfig {
    /// The local UDP socket address media is sent from/received on.
    pub local_addr: SocketAddr,
    /// This side's ICE username fragment (RFC 8445 §5.3), signalled as
    /// `a=ice-ufrag` in the local SDP.
    pub local_ice_ufrag: String,
    /// This side's ICE password (RFC 8445 §5.3), signalled as `a=ice-pwd`.
    pub local_ice_pwd: String,
    /// The remote peer's `a=ice-ufrag` value.
    pub remote_ice_ufrag: String,
    /// The remote peer's `a=ice-pwd` value.
    pub remote_ice_pwd: String,
    /// Whether this side is the ICE controlling agent (RFC 8445 §4). The
    /// WHIP/WHEP offerer is conventionally controlling; a media server
    /// answering an offer is conventionally controlled (`false`).
    pub is_controlling: bool,
    /// This side's DTLS role.
    ///
    /// [`SetupRole::Passive`] (the DTLS server) and [`SetupRole::Active`]
    /// (the DTLS client) are both implemented by [`MediaTransport::new`];
    /// [`SetupRole::ActPass`] is not — it is only ever valid as an SDP
    /// *offer's* `a=setup` value (RFC 8842 §4.1), never a role either side
    /// actually settles into once the answer picks a concrete side.
    pub local_setup: SetupRole,
    /// The remote peer's DTLS certificate fingerprint from its SDP
    /// `a=fingerprint` attribute (RFC 8122 §5), e.g. `"sha-256 AB:CD:…"`.
    /// The DTLS handshake is rejected unless the peer's leaf certificate
    /// hashes to exactly this value.
    pub remote_fingerprint: String,
    /// A STUN server to gather a server-reflexive candidate from, if any
    /// (RFC 8445 §5.1.1.2). `None` gathers a host candidate only.
    pub stun_server: Option<SocketAddr>,
}

/// Embedded: a small ICE candidate set. Provisional until measured (#4834): a WHIP/WHEP session would exercise it.
const TRANSPORT_MAX_REMOTE_CANDIDATES_EMBEDDED: usize = 32;
/// Device: a single peer's candidates.
const TRANSPORT_MAX_REMOTE_CANDIDATES_DEVICE: usize = 64;
/// Server: a full WebRTC candidate set.
const TRANSPORT_MAX_REMOTE_CANDIDATES_SERVER: usize = MAX_REMOTE_CANDIDATES;
/// Headend: the widest set admitted.
const TRANSPORT_MAX_REMOTE_CANDIDATES_HEADEND: usize = 256;

/// Embedded: a short timer floor. No run-time cost: a timing or retry count.
const TRANSPORT_TIMER_FLOOR_EMBEDDED: Duration = Duration::from_millis(5);
/// Device: a normal event-loop floor.
const TRANSPORT_TIMER_FLOOR_DEVICE: Duration = Duration::from_millis(5);
/// Server: a floor that keeps a busy loop from spinning.
const TRANSPORT_TIMER_FLOOR_SERVER: Duration = Duration::from_millis(10);
/// Headend: the production floor.
const TRANSPORT_TIMER_FLOOR_HEADEND: Duration = Duration::from_millis(10);

/// Embedded: the RFC 3711 §3.3.2 replay window. Provisional until measured (#4834): a WHIP/WHEP session would exercise it.
const TRANSPORT_REPLAY_WINDOW_EMBEDDED: usize = MIN_REPLAY_WINDOW;
/// Device: one service's packet window.
const TRANSPORT_REPLAY_WINDOW_DEVICE: usize = 128;
/// Server: a lossy path's packet window.
const TRANSPORT_REPLAY_WINDOW_SERVER: usize = 256;
/// Headend: the widest packet window.
const TRANSPORT_REPLAY_WINDOW_HEADEND: usize = 512;

/// Embedded: a few bad DTLS records before giving up. Provisional until measured (#4834): a WHIP/WHEP session would exercise it.
const TRANSPORT_MAX_BAD_DTLS_RECORDS_EMBEDDED: usize = 4;
/// Device: the usual spoof tolerance.
const TRANSPORT_MAX_BAD_DTLS_RECORDS_DEVICE: usize = 8;
/// Server: a noisy public endpoint.
const TRANSPORT_MAX_BAD_DTLS_RECORDS_SERVER: usize = 16;
/// Headend: the widest spoof tolerance.
const TRANSPORT_MAX_BAD_DTLS_RECORDS_HEADEND: usize = 32;

/// What a [`MediaTransport`] is built against, both chosen by the caller: the clock origin its
/// [`stage::Instant`]s count from, and the cap on remote ICE candidates
/// [`MediaTransport::add_remote_candidate`] admits before it rejects further ones (RFC 8445
/// §6.1.2.5 requires a configurable, enforced limit; see [`MAX_REMOTE_CANDIDATES`] for the
/// recommended value and the amplification concern it bounds).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct MediaTransportBounds {
    /// The `Instant` a caller's [`stage::Instant`] counts from. `rtc-ice` needs `std::time::Instant`,
    /// so the transport bridges the caller's `now` against this origin; it reads no clock itself.
    pub epoch: Instant,
    /// The cap on admitted remote ICE candidates.
    pub max_remote_candidates: usize,
    /// The minimum between two consecutive [`MediaTransport::on_deadline`] calls (see
    /// [`MediaTransport::timer_floor`]).
    pub timer_floor: Duration,
    /// The SRTP and SRTCP replay-list window, in packets (RFC 3711 §3.3.2).
    /// Must be at least [`MIN_REPLAY_WINDOW`]; [`MediaTransport::new`] refuses a
    /// smaller value ([`MediaTransportBounds::validate`]).
    pub replay_window: usize,
    /// How many DTLS records in a row from the selected address may fail to decode before the
    /// association is given up on. A record that fails is discarded and reported
    /// ([`MediaEvent::DtlsRecordDiscarded`]; RFC 6347 §4.1.2.7), since a spoofed datagram on the
    /// 5-tuple could otherwise end a live session; any record that decodes resets the count.
    pub max_consecutive_bad_dtls_records: usize,
}

impl MediaTransportBounds {
    /// The [`broadcast_core::Profile`] preset: every number is a documented constant of
    /// this module, replaceable through its `with_*` setter. The clock origin is not a
    /// limit and is the caller's: it is the one argument beyond the profile.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile, epoch: Instant) -> Self {
        Self {
            epoch,
            max_remote_candidates: profile.select(
                TRANSPORT_MAX_REMOTE_CANDIDATES_EMBEDDED,
                TRANSPORT_MAX_REMOTE_CANDIDATES_DEVICE,
                TRANSPORT_MAX_REMOTE_CANDIDATES_SERVER,
                TRANSPORT_MAX_REMOTE_CANDIDATES_HEADEND,
            ),
            timer_floor: profile.select(
                TRANSPORT_TIMER_FLOOR_EMBEDDED,
                TRANSPORT_TIMER_FLOOR_DEVICE,
                TRANSPORT_TIMER_FLOOR_SERVER,
                TRANSPORT_TIMER_FLOOR_HEADEND,
            ),
            replay_window: profile.select(
                TRANSPORT_REPLAY_WINDOW_EMBEDDED,
                TRANSPORT_REPLAY_WINDOW_DEVICE,
                TRANSPORT_REPLAY_WINDOW_SERVER,
                TRANSPORT_REPLAY_WINDOW_HEADEND,
            ),
            max_consecutive_bad_dtls_records: profile.select(
                TRANSPORT_MAX_BAD_DTLS_RECORDS_EMBEDDED,
                TRANSPORT_MAX_BAD_DTLS_RECORDS_DEVICE,
                TRANSPORT_MAX_BAD_DTLS_RECORDS_SERVER,
                TRANSPORT_MAX_BAD_DTLS_RECORDS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::epoch`].
    #[must_use]
    pub const fn with_epoch(mut self, epoch: Instant) -> Self {
        self.epoch = epoch;
        self
    }

    /// Replace [`Self::max_remote_candidates`].
    #[must_use]
    pub const fn with_max_remote_candidates(mut self, max_remote_candidates: usize) -> Self {
        self.max_remote_candidates = max_remote_candidates;
        self
    }

    /// Replace [`Self::timer_floor`].
    #[must_use]
    pub const fn with_timer_floor(mut self, timer_floor: Duration) -> Self {
        self.timer_floor = timer_floor;
        self
    }

    /// Replace [`Self::replay_window`].
    #[must_use]
    pub const fn with_replay_window(mut self, replay_window: usize) -> Self {
        self.replay_window = replay_window;
        self
    }

    /// Replace [`Self::max_consecutive_bad_dtls_records`].
    #[must_use]
    pub const fn with_max_consecutive_bad_dtls_records(
        mut self,
        max_consecutive_bad_dtls_records: usize,
    ) -> Self {
        self.max_consecutive_bad_dtls_records = max_consecutive_bad_dtls_records;
        self
    }

    /// Refuse a bound that cannot work: a `timer_floor` of zero removes the floor that stops
    /// [`MediaTransport::on_deadline`] spinning a core, and `max_remote_candidates == 0` drops
    /// every datagram from every peer so ICE can never complete.
    ///
    /// # Errors
    ///
    /// [`MediaError::InvalidBounds`] naming the field.
    pub fn validate(&self) -> Result<(), MediaError> {
        if self.timer_floor.is_zero() {
            return Err(MediaError::InvalidBounds {
                field: "timer_floor",
                rule: "must not be zero",
            });
        }
        if self.max_remote_candidates == 0 {
            return Err(MediaError::InvalidBounds {
                field: "max_remote_candidates",
                rule: "must be at least 1",
            });
        }
        if self.replay_window < MIN_REPLAY_WINDOW {
            return Err(MediaError::InvalidBounds {
                field: "replay_window",
                rule: "must be at least the RFC 3711 section 3.3.2 minimum (MIN_REPLAY_WINDOW)",
            });
        }
        Ok(())
    }
}

/// Manual `Debug`: the ICE passwords authenticate STUN connectivity checks and
/// never render (issue #1142).
impl core::fmt::Debug for MediaTransportConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MediaTransportConfig")
            .field("local_addr", &self.local_addr)
            .field("local_ice_ufrag", &self.local_ice_ufrag)
            .field("local_ice_pwd", &"<redacted>")
            .field("remote_ice_ufrag", &self.remote_ice_ufrag)
            .field("remote_ice_pwd", &"<redacted>")
            .field("is_controlling", &self.is_controlling)
            .field("local_setup", &self.local_setup)
            .field("remote_fingerprint", &self.remote_fingerprint)
            .field("stun_server", &self.stun_server)
            .finish()
    }
}

impl MediaTransportConfig {
    /// Build the transport config from the fields with no sensible default;
    /// `is_controlling` (`false`) and `stun_server` (`None`) default via the
    /// `with_*` setters.
    #[must_use]
    pub fn new(
        local_addr: SocketAddr,
        local_ice_ufrag: String,
        local_ice_pwd: String,
        remote_ice_ufrag: String,
        remote_ice_pwd: String,
        local_setup: SetupRole,
        remote_fingerprint: String,
    ) -> Self {
        Self {
            local_addr,
            local_ice_ufrag,
            local_ice_pwd,
            remote_ice_ufrag,
            remote_ice_pwd,
            is_controlling: false,
            local_setup,
            remote_fingerprint,
            stun_server: None,
        }
    }

    /// Set whether this side is the ICE controlling agent.
    #[must_use]
    pub fn with_is_controlling(mut self, is_controlling: bool) -> Self {
        self.is_controlling = is_controlling;
        self
    }

    /// Attach a STUN server for server-reflexive candidate gathering.
    #[must_use]
    pub fn with_stun_server(mut self, stun_server: SocketAddr) -> Self {
        self.stun_server = Some(stun_server);
        self
    }
}

/// The RFC 3550 §5.3.1 header extension carried by a [`DecryptedRtp`]
/// packet, if `X=1`: an owned copy of [`rtp_packet::HeaderExtension`], whose
/// `data` borrows from the (transient, decrypt-local) plaintext buffer —
/// `DecryptedRtp` itself is fully owned, so it needs its own copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedRtpExtension {
    /// `defined by profile` — a 16-bit identifier whose meaning is entirely
    /// profile-specific (§5.3.1), e.g. RFC 8285 one-/two-byte multiplexing,
    /// or a single-purpose extension such as RFC 5285's predecessor uses
    /// (CVO video orientation, AV1 dependency descriptor, `mid`/`rid`).
    pub profile_id: u16,
    /// The extension data, opaque at this layer (RFC 3550 §5.3.1: "the
    /// actual format of the extension is specified by the profile").
    pub data: Bytes,
}

/// An RTP packet decrypted from an inbound SRTP packet (RFC 3711), with its
/// RFC 3550 §5.1 fixed-header fields promoted to typed fields. `payload` is
/// the still-opaque coded media — this crate never decodes it, the same
/// convention `rtp-packet` itself documents for [`rtp_packet::RtpPacket`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedRtp {
    /// `marker (M)` (RFC 3550 §5.1).
    pub marker: bool,
    /// `payload type (PT)`, 7 bits (RFC 3550 §5.1).
    pub payload_type: u8,
    /// `sequence number` (RFC 3550 §5.1).
    pub sequence_number: u16,
    /// `timestamp` (RFC 3550 §5.1).
    pub timestamp: u32,
    /// `SSRC` — synchronization source identifier (RFC 3550 §5.1).
    pub ssrc: u32,
    /// The CSRC identifier list (RFC 3550 §5.1).
    pub csrc: Vec<u32>,
    /// The §5.3.1 header extension, if `X=1` (RFC 8285 CVO/AV1-dependency-
    /// descriptor/`mid`/`rid` and similar are carried this way; audit
    /// run-09 W20 — this used to be dropped between decrypt and the caller).
    pub extension: Option<DecryptedRtpExtension>,
    /// The opaque coded media payload.
    pub payload: Bytes,
}

impl DecryptedRtp {
    /// Rebuilds the wire-format RTP packet (RFC 3550 §5.1 fixed header, CSRC
    /// list, §5.3.1 header extension, payload) this packet was decrypted
    /// from — the shape every RTP depacketiser in the workspace takes, so the
    /// promotion to typed fields above is not a one-way door. The bytes are
    /// [`rtp_packet::RtpPacket`]'s, so the framing is that codec's only: a
    /// §5.3.1 extension is written back with `X` set, its profile and length,
    /// so RFC 8285 `mid`/`rid`/CVO survive to the depacketiser.
    ///
    /// Padding is not re-rendered: the payload is the coded media alone.
    ///
    /// # Errors
    ///
    /// [`Error::Media`] when `rtp-packet` refuses to serialise the packet
    /// (a CSRC or extension length its header cannot describe).
    pub fn to_wire(&self) -> Result<Vec<u8>, Error> {
        let packet = rtp_packet::RtpPacket {
            marker: self.marker,
            payload_type: self.payload_type,
            sequence_number: self.sequence_number.into(),
            timestamp: self.timestamp,
            ssrc: self.ssrc.into(),
            csrc: self.csrc.clone(),
            extension: self
                .extension
                .as_ref()
                .map(|ext| rtp_packet::HeaderExtension {
                    profile_id: ext.profile_id,
                    data: &ext.data,
                }),
            padding: None,
            payload: &self.payload,
        };
        let mut out = vec![0u8; packet.serialized_len()];
        packet
            .serialize_into(&mut out)
            .map_err(|e| Error::Media(MediaError::Other(format!("rtp serialize: {e}"))))?;
        Ok(out)
    }
}

/// One outbound UDP datagram [`MediaTransport::poll_transmit`] wants sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    /// Destination address.
    pub peer: SocketAddr,
    /// The datagram bytes.
    pub bytes: Vec<u8>,
}

/// ICE connection state reported by [`MediaEvent::IceStateChanged`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IceConnectionState {
    /// No state was set.
    Unspecified,
    /// ICE agent is gathering addresses.
    New,
    /// ICE agent is checking candidate pairs.
    Checking,
    /// ICE agent has a working candidate pair.
    Connected,
    /// ICE agent finished checking.
    Completed,
    /// ICE agent never connected.
    Failed,
    /// ICE agent disconnected.
    Disconnected,
    /// ICE agent closed.
    Closed,
}

impl IceConnectionState {
    /// The state name.
    pub fn name(&self) -> &'static str {
        match self {
            IceConnectionState::Unspecified => "Unspecified",
            IceConnectionState::New => "New",
            IceConnectionState::Checking => "Checking",
            IceConnectionState::Connected => "Connected",
            IceConnectionState::Completed => "Completed",
            IceConnectionState::Failed => "Failed",
            IceConnectionState::Disconnected => "Disconnected",
            IceConnectionState::Closed => "Closed",
        }
    }
}

broadcast_core::impl_spec_display!(IceConnectionState);

/// A gathered ICE candidate's marshalled attribute body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCandidate(alloc::string::String);

impl IceCandidate {
    /// The candidate from its marshalled attribute body.
    #[must_use]
    pub const fn new(body: alloc::string::String) -> Self {
        Self(body)
    }

    /// The marshalled candidate string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for IceCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<alloc::string::String> for IceCandidate {
    fn from(s: alloc::string::String) -> Self {
        IceCandidate::new(s)
    }
}

impl From<&str> for IceCandidate {
    fn from(s: &str) -> Self {
        IceCandidate::new(s.to_string())
    }
}

/// Events [`MediaTransport`] reports to its caller.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MediaEvent {
    /// A new local candidate finished gathering (currently: the
    /// server-reflexive candidate, once STUN resolves it). The string is
    /// the ICE candidate-attribute body (RFC 8839 §5.1) *without* the
    /// leading `a=candidate:` — [`rtc_ice::candidate::Candidate::marshal`]'s
    /// own format — for the caller to fold into a Trickle-ICE fragment.
    LocalCandidateGathered(IceCandidate),
    /// The ICE agent's connection state changed. Carries
    /// `rtc_ice::state::ConnectionState`'s own `Display` text (that type is
    /// `rtc-ice`'s, not this crate's, so it does not get its own
    /// `name()`/`impl_spec_display!` pair here).
    IceStateChanged(IceConnectionState),
    /// The DTLS handshake completed and the SRTP decrypt context is ready;
    /// inbound [`MediaEvent::Rtp`]/[`MediaEvent::Rtcp`] events can now be
    /// produced.
    DtlsHandshakeComplete,
    /// The peer closed the DTLS association with a `close_notify` alert
    /// (RFC 5246 section 7.2.1). The reply `close_notify` is queued for
    /// [`MediaTransport::poll_transmit`], and the SRTP contexts are dropped:
    /// nothing more decrypts or encrypts on this transport.
    DtlsClosed,
    /// A decrypted, parsed inbound RTP packet.
    Rtp(DecryptedRtp),
    /// A decrypted inbound RTCP compound packet (RFC 3550 §6.1), parsed by
    /// the workspace's own `rtp_packet::rtcp` crate.
    Rtcp(rtp_packet::rtcp::CompoundPacket),
    /// An inbound SRTCP packet that decrypted and **authenticated** under
    /// the negotiated key (RFC 3711 §3.4), but whose plaintext is not a
    /// well-formed RFC 3550 §6 compound `rtp_packet::rtcp` can parse at all —
    /// e.g. a bad version field, a truncated packet, or a leading
    /// SDES/BYE/APP not preceded by a report. It is a genuine packet from
    /// the authenticated peer (so, e.g., proof the peer is still live), not
    /// a transport error; carries the parse error that explains why it was
    /// not surfaced as [`MediaEvent::Rtcp`].
    ///
    /// This is now the **rare** case: the RFC 4585 RTPFB/PSFB feedback
    /// (NACK, PLI, REMB, transport-cc) or RFC 3611 XR packets a browser
    /// receiver sends continuously — including as the *only* packet in a
    /// Reduced-Size RTCP datagram (RFC 5506 §4.1) — decode fine as
    /// [`MediaEvent::Rtcp`] via `rtp_packet::rtcp::RtcpPacket::Unknown`, so an SR/RR
    /// sharing that datagram is no longer discarded along with them (#1071).
    RtcpUnsupported(rtp_packet::rtcp::Error),
    /// An inbound datagram in the RFC 5764 §5.1.2 SRTP/SRTCP band
    /// (first byte 128..=191) failed authentication under both the
    /// current and (if any) retired read key.
    ///
    /// This is the EXPECTED outcome for spoofed or garbage traffic, not a
    /// transport error: post-handshake, this crate accepts datagrams from
    /// any source address (RFC 8445 gives no further authentication once a
    /// pair is selected — SRTP's own auth tag is the check), so anyone can
    /// send a byte in this range to the port. Before this event existed,
    /// [`MediaTransport::handle_datagram`] returned `Err` for this case,
    /// making it a fatal-looking result for every caller (audit run-09 W20;
    /// `multimux` already had to special-case exactly this after it tore
    /// down live WHIP ingests on the first stray datagram).
    AuthFailure {
        /// `true` for an RFC 5761 §4 RTCP packet type, `false` for RTP.
        is_rtcp: bool,
        /// The decrypt/parse failure.
        reason: MediaError,
    },
    /// An SRTP or SRTCP datagram arrived from an address other than the
    /// remote address of the selected ICE candidate pair (RFC 8445 §6.2.1)
    /// and was dropped before any decryption, so it consumed no replay slot.
    UnselectedSource {
        /// Where the datagram came from.
        addr: SocketAddr,
    },
    /// A DTLS record from the selected address did not decode and was discarded (RFC 6347
    /// §4.1.2.7); the association continues until
    /// [`MediaTransportBounds::max_consecutive_bad_dtls_records`] of them arrive in a row.
    DtlsRecordDiscarded {
        /// How many records in a row have now failed to decode.
        consecutive: usize,
        /// The decode failure.
        reason: MediaError,
    },
    /// [`MediaTransport::on_deadline`]'s underlying ICE or DTLS timer
    /// drive returned an error (audit run-09 W20). Before this event
    /// existed these were silently discarded (`let _ =`), so a failed DTLS
    /// handshake (fatal alert, retransmit exhaustion) or an ICE agent error
    /// showed up only as silence — the caller never learned anything had
    /// gone wrong.
    TimerError(MediaError),
}

/// The ICE + DTLS-SRTP media transport for one peer connection.
///
/// Owns no socket: [`Self::poll_transmit`] / [`Self::handle_datagram`] /
/// [`Self::on_deadline`] are the whole IO surface — see the `media`
/// module doc for the push/pull shape and the demultiplexing rules applied
/// in [`Self::handle_datagram`].
pub struct MediaTransport {
    local_addr: SocketAddr,
    local_fingerprint: String,
    /// The parsed [`MediaTransportConfig::remote_fingerprint`] digest: the
    /// SHA-256 the peer's leaf certificate must hash to (RFC 8122 §5,
    /// RFC 5764 §5). Checked in the DTLS verify callback and re-checked on
    /// every handshake completion before any SRTP key is derived.
    remote_fingerprint_digest: [u8; FINGERPRINT_LEN],
    local_setup: SetupRole,
    ice: IceAgent,
    dtls: DtlsEndpoint,
    /// Set only for [`SetupRole::Active`]: the client-role handshake config
    /// [`Self::maybe_start_active_dtls`] hands to [`DtlsEndpoint::connect`]
    /// once ICE has nominated a pair (see that method's doc). `None` for
    /// [`SetupRole::Passive`], which never dials out.
    dtls_client_config: Option<Arc<HandshakeConfig>>,
    /// The peer address of the current (or most recent) DTLS association,
    /// set once a handshake completes. [`Self::rekey`] needs it to tear
    /// down that association and, for [`SetupRole::Active`], redial a
    /// fresh one.
    dtls_peer: Option<SocketAddr>,
    /// The remote address of the selected ICE candidate pair (RFC 8445
    /// §6.2.1), recorded from the same `SelectedCandidatePairChange` event
    /// that starts an Active-role dial. DTLS is accepted only from this
    /// address — see [`Self::handle_dtls_datagram`]. `None` until ICE
    /// selects a pair, which means all DTLS datagrams are dropped.
    selected_pair_addr: Option<SocketAddr>,
    srtp_read: Option<SrtpContext>,
    srtp_write: Option<SrtpContext>,
    /// RFC 3711 §9.2 packet counters for the *current* `srtp_write`/
    /// `srtp_read` key epoch — see [`MAXIMUM_LIFETIME_PACKETS`] and
    /// [`Self::needs_rekey`]. Reset to zero by [`Self::rekey`].
    write_rtp_count: u64,
    write_rtcp_count: u64,
    read_rtp_count: u64,
    read_rtcp_count: u64,
    /// RFC 5764 §5.2: the read context [`Self::rekey`] just retired,
    /// paired with the [`Instant`] it must be dropped by (the rekey time
    /// plus [`RETIRED_KEY_RETENTION`]) so a reordered packet keyed under
    /// it can still be decrypted in the meantime. Purged by
    /// [`Self::purge_expired_retired_key`].
    retired_srtp_read: Option<(SrtpContext, Instant)>,
    gather: Option<StunGather>,
    /// The crypto provider (`rtc-crypto` 0.21 takes it explicitly everywhere:
    /// ICE agent, DTLS config/certificate, SRTP contexts), resolved once from
    /// the feature-selected default at construction.
    crypto_provider: Arc<dyn RTCCryptoProvider>,
    /// Remote candidates admitted so far via [`Self::add_remote_candidate`],
    /// capped at [`Self::max_remote_candidates`]. `rtc-ice`'s `IceAgent`
    /// keeps its own remote-candidate list privately (no public getter), so
    /// this is the only place that count is observable from here.
    remote_candidate_count: usize,
    /// This transport's own monotonic epoch: the `Instant` a caller's
    /// [`stage::Instant`] counts from. Every public entry point converts the
    /// caller's `now` with [`Self::instant_at`] and converts a deadline back
    /// with [`Self::stamp_at`]; the `rtc-ice`/`rtc-dtls`/`rtc-stun` core keeps
    /// its own `Instant` arithmetic behind this boundary.
    epoch: Instant,
    timer_floor: Duration,
    /// [`MediaTransportBounds::replay_window`], applied to both SRTP and SRTCP read contexts.
    replay_window: usize,
    /// [`MediaTransportBounds::max_consecutive_bad_dtls_records`].
    max_consecutive_bad_dtls_records: usize,
    /// DTLS records in a row that failed to decode; reset by one that decodes.
    consecutive_bad_dtls_records: usize,
    /// This transport's copy of [`MediaTransportBounds::max_remote_candidates`]
    /// (RFC 8445 §6.1.2.5's configurable cap).
    max_remote_candidates: usize,
    /// Every distinct remote `SocketAddr` already counted toward
    /// [`Self::max_remote_candidates`]: the address of each explicitly added
    /// remote candidate ([`Self::add_remote_candidate`]) plus every new source
    /// address whose STUN check proved it came from the peer (see
    /// [`Self::check_is_authenticated`]) and that [`Self::handle_stun_datagram`]
    /// let through to the ICE agent.
    ///
    /// `rtc-ice` 0.20.0 creates its own peer-reflexive remote candidate (and
    /// a new candidate pair) for *every* authenticated STUN Binding Request
    /// from a source address it does not already recognize — see
    /// `agent::mod::handle_inbound`'s `remote_candidate_index.is_none()`
    /// branch — entirely bypassing `add_remote_candidate`'s own cap, since
    /// that path is never called. RFC 8445 §19.5.1's amplification concern
    /// applies directly: the peer is untrusted (any WHEP viewer) and knows
    /// ice-ufrag/ice-pwd from the negotiated SDP, so it can authenticate as
    /// many Binding Requests as it likes from as many source ports as it
    /// likes. Since `rtc-ice` keeps its remote-candidate list private (no
    /// public getter), gating new source addresses here, before they ever
    /// reach the agent, is the only enforcement point available.
    ///
    /// Only a check the agent itself would accept consumes a slot: any host
    /// able to reach the media port can send a STUN-shaped datagram naming no
    /// credentials, and admitting those first would let a few dozen of them
    /// exhaust the budget before the real peer's peer-reflexive address ever
    /// arrives (audit 20 finding 11).
    known_remote_addrs: HashSet<SocketAddr>,
    /// Test-only injection: if `Some`, the next [`Self::on_deadline`] emits
    /// this as a [`MediaEvent::TimerError`] (instead of any real timer drive).
    /// Lets an integration test drive the caller's fatal-timer-error handling
    /// without staging an internal ICE/DTLS timer failure.
    #[cfg(feature = "test-seams")]
    pending_timer_error: Option<MediaError>,
    /// Test-only: when set, [`Self::next_deadline`] reports an always-overdue
    /// deadline (a stuck transport whose timer is perpetually due) while
    /// [`Self::on_deadline`] does nothing — the state the WHEP fairness
    /// test uses to prove a stuck deadline cannot starve the silence reap.
    #[cfg(feature = "test-seams")]
    stuck_timer: bool,
}

/// The `Instant` a caller's [`stage::Instant`] names, counted from this transport's `epoch`. A caller
/// whose `now` precedes the epoch has no representable instant; it clamps to the epoch, which only
/// makes an overdue timer fire at once.
fn instant_at(epoch: Instant, now: stage::Instant) -> Instant {
    epoch.checked_add(now.since_epoch()).unwrap_or(epoch)
}

/// The [`stage::Instant`] an `Instant` names, counted from this transport's `epoch`. An instant before
/// the epoch reads as zero.
fn stamp_at(epoch: Instant, at: Instant) -> stage::Instant {
    stage::Instant::from_instant(epoch, at)
}

impl MediaTransport {
    /// Build a transport for one peer connection.
    ///
    /// `now` is the caller's clock reading at construction: every internal
    /// timer (ICE agent, STUN gatherer) is scheduled from it, and the
    /// transport never reads the wall clock itself. Schedule
    /// [`Self::on_deadline`] at [`Self::next_deadline`], never on a fixed
    /// tick.
    ///
    /// Generates a fresh self-signed DTLS certificate — WebRTC authenticates
    /// peers by the SDP-signalled fingerprint (RFC 8122), not a CA chain, so
    /// self-signed is the norm — and a host ICE candidate from
    /// `config.local_addr`. If `config.stun_server` is set, gathering a
    /// server-reflexive candidate begins immediately; watch for
    /// [`MediaEvent::LocalCandidateGathered`] from [`Self::handle_datagram`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Media`] if `config.remote_fingerprint` is not a
    /// well-formed SHA-256 SDP fingerprint (RFC 8122 §5 — see
    /// [`parse_remote_fingerprint`] for producing one from an SDP body), if
    /// `config.local_setup` is [`SetupRole::ActPass`] (never a role a
    /// concrete transport can be built with — see
    /// [`MediaTransportConfig::local_setup`]), or if certificate generation
    /// or ICE/DTLS setup fails.
    pub fn new(
        config: MediaTransportConfig,
        now: stage::Instant,
        bounds: MediaTransportBounds,
    ) -> Result<Self, Error> {
        let remote_fingerprint_digest = parse_fingerprint_value(&config.remote_fingerprint)
            .map_err(|e| Error::Media(e.into()))?;
        if config.local_setup == SetupRole::ActPass {
            return Err(Error::Media(MediaError::Other(
                "local_setup ActPass is only valid as an SDP offer's a=setup value; the \
                 answer (or this side's own choice, if answering) must resolve to Active or \
                 Passive before a MediaTransport can be built"
                    .to_string(),
            )));
        }

        // Generates a fresh self-signed certificate — WebRTC authenticates
        // peers by the SDP-signalled fingerprint (RFC 8122), not a CA chain,
        // so self-signed is the norm.
        let crypto_provider = default_provider().map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "resolve default crypto provider: {e}"
            )))
        })?;
        let certificate = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            crypto_provider.crypto(),
        )
        .map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "generate self-signed certificate: {e}"
            )))
        })?;
        Self::with_certificate(
            config,
            remote_fingerprint_digest,
            certificate,
            crypto_provider,
            now,
            bounds,
        )
    }

    /// Construct a transport over a caller-supplied DTLS certificate. The
    /// certificate *is* this side's identity — its SHA-256 fingerprint is
    /// what the peer signals as `a=fingerprint` — so supplying it (rather
    /// than `new`'s internally-generated one) lets a caller know the
    /// fingerprint before construction and build a pair that already hold
    /// each other's genuine fingerprint. The remote's digest is still read
    /// from `config.remote_fingerprint` (verified against the peer's leaf
    /// certificate during the handshake).
    ///
    /// `#[doc(hidden)]`: a loopback-test seam, not a public API promise — it
    /// exists so an in-tree integration test can drive a real ICE + DTLS +
    /// SRTP handshake against a peer transport without a browser.
    #[doc(hidden)]
    #[cfg(feature = "test-seams")]
    pub fn with_certificate_for_test(
        config: MediaTransportConfig,
        certificate: Certificate,
        now: stage::Instant,
        bounds: MediaTransportBounds,
    ) -> Result<Self, Error> {
        let crypto_provider = default_provider().map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "resolve default crypto provider: {e}"
            )))
        })?;
        let remote_fingerprint_digest = parse_fingerprint_value(&config.remote_fingerprint)
            .map_err(|e| Error::Media(e.into()))?;
        Self::with_certificate(
            config,
            remote_fingerprint_digest,
            certificate,
            crypto_provider,
            now,
            bounds,
        )
    }

    /// The shared construction body. Split out from [`Self::new`] only so a
    /// test can supply the certificate (and thereby give a peer pair each
    /// other's genuine fingerprint before construction — impossible through
    /// the public API, since `new` generates the certificate itself); see
    /// the loopback tests in the test module.
    fn with_certificate(
        config: MediaTransportConfig,
        remote_fingerprint_digest: [u8; FINGERPRINT_LEN],
        certificate: Certificate,
        crypto_provider: Arc<dyn RTCCryptoProvider>,
        now: stage::Instant,
        bounds: MediaTransportBounds,
    ) -> Result<Self, Error> {
        bounds.validate().map_err(Error::Media)?;
        let epoch = bounds.epoch;
        let now = instant_at(epoch, now);
        let is_client = config.local_setup == SetupRole::Active;

        let local_fingerprint = sha256_fingerprint(certificate.certificate[0].as_ref());

        let agent_config = AgentConfig {
            local_ufrag: config.local_ice_ufrag.clone(),
            local_pwd: config.local_ice_pwd.clone(),
            is_controlling: config.is_controlling,
            multicast_dns_mode: MulticastDnsMode::Disabled,
            candidate_types: vec![CandidateType::Host, CandidateType::ServerReflexive],
            ..Default::default()
        };
        let mut ice = IceAgent::new(now, Arc::new(agent_config), crypto_provider.clone())
            .map_err(|e| Error::Media(MediaError::Other(format!("new ice agent: {e}"))))?;

        let host_candidate = CandidateHostConfig {
            base_config: CandidateConfig {
                network: "udp".to_string(),
                address: config.local_addr.ip().to_string(),
                port: config.local_addr.port(),
                component: 1,
                ..Default::default()
            },
            ..Default::default()
        }
        .new_candidate_host()
        .map_err(|e| Error::Media(MediaError::Other(format!("build host candidate: {e}"))))?;
        ice.add_local_candidate(host_candidate)
            .map_err(|e| Error::Media(MediaError::Other(format!("add host candidate: {e}"))))?;

        ice.start_connectivity_checks(
            now,
            config.is_controlling,
            config.remote_ice_ufrag.clone(),
            config.remote_ice_pwd.clone(),
        )
        .map_err(|e| Error::Media(MediaError::Other(format!("start connectivity checks: {e}"))))?;

        // RFC 5764 §4.1: is_client picks which handshake role rtc-dtls
        // builds this config for. `remote_addr: None` — this cut never sets
        // an explicit `server_name`. `with_insecure_skip_verify(true)` only
        // disables CA-chain verification (WebRTC has none — peers are
        // authenticated by the SDP-signalled fingerprint, RFC 8122 §5 /
        // RFC 5764 §5); the actual identity check is the verify callback
        // below, which runs for both roles regardless of that flag and
        // accepts only a leaf certificate hashing to the configured
        // remote-fingerprint digest.
        let expected_remote_digest = remote_fingerprint_digest;
        let verify_peer_certificate: VerifyPeerCertificateFn = Arc::new(move |certs, _chains| {
            if peer_cert_fingerprint_ok(certs, &expected_remote_digest) {
                Ok(())
            } else {
                Err(SharedError::ErrInvalidCertificate)
            }
        });
        let builder = ConfigBuilder::default()
            .with_crypto_provider(crypto_provider.clone())
            .with_certificates(vec![certificate])
            .with_srtp_protection_profiles(vec![OFFERED_SRTP_PROFILE])
            .with_insecure_skip_verify(true)
            .with_verify_peer_certificate(Some(verify_peer_certificate));
        // The passive/server role must REQUIRE a client certificate: the
        // fingerprint check is the only authentication either side gets, so
        // without a client certificate there would be nothing to verify and
        // an anonymous peer could complete the handshake.
        let builder = if is_client {
            builder
        } else {
            builder.with_client_auth(ClientAuthType::RequireAnyClientCert)
        };
        let handshake_config = Arc::new(builder.build(is_client, None).map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "build dtls handshake config: {e}"
            )))
        })?);

        // Passive (DTLS server): the config is installed as the endpoint's
        // server_config, so an inbound ClientHello from the peer implicitly
        // starts an association (RFC 5764 §5.1.2's "forward to DTLS" band).
        // Active (DTLS client): no server_config — this side must dial out
        // itself via `DtlsEndpoint::connect`, which happens once ICE
        // nominates a pair (see `Self::maybe_start_active_dtls`); the
        // config is retained in `dtls_client_config` for that call.
        let (dtls_server_config, dtls_client_config) = if is_client {
            (None, Some(handshake_config))
        } else {
            (Some(handshake_config), None)
        };
        let dtls = DtlsEndpoint::new(
            config.local_addr,
            TransportProtocol::UDP,
            dtls_server_config,
        );

        let gather = match config.stun_server {
            Some(server) => Some(StunGather::new(now, config.local_addr, server)?),
            None => None,
        };

        Ok(Self {
            local_addr: config.local_addr,
            local_fingerprint,
            remote_fingerprint_digest,
            local_setup: config.local_setup,
            ice,
            dtls,
            dtls_client_config,
            dtls_peer: None,
            selected_pair_addr: None,
            srtp_read: None,
            srtp_write: None,
            write_rtp_count: 0,
            write_rtcp_count: 0,
            read_rtp_count: 0,
            read_rtcp_count: 0,
            retired_srtp_read: None,
            gather,
            crypto_provider,
            remote_candidate_count: 0,
            epoch,
            max_remote_candidates: bounds.max_remote_candidates,
            timer_floor: bounds.timer_floor,
            replay_window: bounds.replay_window,
            max_consecutive_bad_dtls_records: bounds.max_consecutive_bad_dtls_records,
            consecutive_bad_dtls_records: 0,
            known_remote_addrs: HashSet::new(),
            #[cfg(feature = "test-seams")]
            pending_timer_error: None,
            #[cfg(feature = "test-seams")]
            stuck_timer: false,
        })
    }

    /// Local ICE candidates as `a=candidate:` attribute bodies (the
    /// `rtc_ice::candidate::Candidate::marshal` form, without the
    /// `candidate:` prefix), for the caller's SDP answer or Trickle-ICE
    /// fragment.
    pub fn local_candidates(&self) -> Vec<String> {
        self.ice
            .get_local_candidates()
            .iter()
            .map(|c| c.marshal())
            .collect()
    }

    /// The SHA-256 fingerprint of this side's self-signed DTLS certificate
    /// (RFC 8122), colon-hex formatted exactly as the SDP `a=fingerprint`
    /// value expects after its `sha-256 ` prefix.
    pub fn local_fingerprint(&self) -> &str {
        &self.local_fingerprint
    }

    /// This side's DTLS role, as given to [`MediaTransportConfig::local_setup`].
    pub fn local_setup(&self) -> SetupRole {
        self.local_setup
    }

    /// Add a remote ICE candidate (the candidate-attribute body, e.g. from
    /// `a=candidate:<this>` in the remote's SDP or a Trickle-ICE fragment).
    ///
    /// # Errors
    ///
    /// Also returns [`Error::Media`] once
    /// [`MediaTransportBounds::max_remote_candidates`] remote candidates
    /// have already been admitted (RFC 8445 §6.1.2.5) — every candidate past
    /// the cap is rejected, never silently dropped.
    pub fn add_remote_candidate(&mut self, candidate: &str) -> Result<(), Error> {
        if self.remote_candidate_count >= self.max_remote_candidates {
            let cap = self.max_remote_candidates;
            return Err(Error::Media(MediaError::Other(format!(
                "remote candidate count exceeds the {cap}-candidate cap (RFC 8445 §6.1.2.5)"
            ))));
        }
        let c = unmarshal_candidate(candidate).map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "unmarshal remote candidate {candidate:?}: {e}"
            )))
        })?;
        // Counted here, before the `rtc-ice` call: this bounds the number of
        // candidates handed to the agent's connectivity-check machinery
        // regardless of whether the agent itself treats one as a duplicate
        // or otherwise filters it (`rtc-ice` 0.20.0 keeps its own remote
        // candidate list privately, so this is the only cap available).
        self.remote_candidate_count += 1;
        self.known_remote_addrs.insert(c.addr());
        self.ice
            .add_remote_candidate(c)
            .map_err(|e| Error::Media(MediaError::Other(format!("add remote candidate: {e}"))))?;
        Ok(())
    }

    /// ICE restart (RFC 8445 §9, as driven by RFC 9725 §4.3.2 / RFC 8840):
    /// installs new local and remote ICE credentials, discards the previous
    /// remote candidates and candidate pairs, and starts new connectivity
    /// checks, **without touching DTLS or SRTP**: the DTLS association, its
    /// keys and `srtp_read`/`srtp_write` carry on, so media sent over the old
    /// pair keeps flowing until the new pair is nominated. The local
    /// candidates are kept (the socket is unchanged); the caller adds the
    /// peer's new remote candidates afterwards with
    /// [`Self::add_remote_candidate`], whose
    /// [`MediaTransportBounds::max_remote_candidates`] budget starts over.
    ///
    /// `local_ufrag`/`local_pwd` are the credentials this side now
    /// advertises; `remote_ufrag`/`remote_pwd` are the peer's new ones.
    ///
    /// # Errors
    ///
    /// [`Error::Media`] if a credential is empty or too short for RFC 8445
    /// §5.4 (a `ufrag` of at least 24 bits, a `pwd` of at least 128 bits).
    /// The transport is left unchanged on error.
    pub fn restart_ice(
        &mut self,
        local_ufrag: &str,
        local_pwd: &str,
        remote_ufrag: &str,
        remote_pwd: &str,
        now: stage::Instant,
    ) -> Result<(), Error> {
        let now = instant_at(self.epoch, now);
        if remote_ufrag.is_empty() || remote_pwd.is_empty() {
            return Err(Error::Media(MediaError::Other(
                "ice restart: remote ufrag/pwd must not be empty".to_string(),
            )));
        }
        self.ice
            .generate_restart_credentials(local_ufrag.to_string(), local_pwd.to_string())
            .map_err(|e| {
                Error::Media(MediaError::Other(format!("ice restart credentials: {e}")))
            })?;
        self.ice
            .apply_restart(now, true)
            .map_err(|e| Error::Media(MediaError::Other(format!("apply ice restart: {e}"))))?;
        self.ice
            .set_remote_credentials(remote_ufrag.to_string(), remote_pwd.to_string())
            .map_err(|e| {
                Error::Media(MediaError::Other(format!(
                    "ice restart remote credentials: {e}"
                )))
            })?;
        self.remote_candidate_count = 0;
        self.known_remote_addrs.clear();
        Ok(())
    }

    /// The next outbound datagram to send, if any. Drains the ICE agent's,
    /// the DTLS endpoint's, and (while gathering) the STUN client's write
    /// queues, in that order.
    pub fn poll_transmit(&mut self) -> Option<Datagram> {
        if let Some(msg) = Protocol::poll_write(&mut self.ice) {
            return Some(Datagram {
                peer: msg.transport.peer_addr,
                bytes: msg.message.to_vec(),
            });
        }
        if let Some(msg) = self.dtls.poll_transmit() {
            let peer = match (self.dtls_peer, self.selected_pair_addr) {
                (Some(key), Some(selected)) if msg.transport.peer_addr == key => selected,
                _ => msg.transport.peer_addr,
            };
            return Some(Datagram {
                peer,
                bytes: msg.message.to_vec(),
            });
        }
        if let Some(gather) = &mut self.gather
            && let Some(msg) = gather.poll_transmit()
        {
            return Some(Datagram {
                peer: msg.transport.peer_addr,
                bytes: msg.message.to_vec(),
            });
        }
        None
    }

    /// Drive ICE/DTLS/STUN-gather timers. Call periodically (the underlying
    /// `rtc-ice`/`rtc-stun` retransmission schedules are sub-second) even
    /// when no datagrams are arriving.
    ///
    /// Returns any [`MediaEvent::TimerError`]s the drive produced. Before
    /// this returned anything, a failed ICE or DTLS timer drive (handshake
    /// failure, a fatal alert) was silently discarded (`let _ =`), so the
    /// caller never learned anything had gone wrong — it just saw silence
    /// (audit run-09 W20).
    pub fn on_deadline(&mut self, now: stage::Instant) -> Vec<MediaEvent> {
        let now = instant_at(self.epoch, now);
        let mut events = Vec::new();
        // Test-only injection: a staged timer error takes the place of a real
        // (hard-to-stage) ICE/DTLS failure, and is single-fire.
        #[cfg(feature = "test-seams")]
        if let Some(err) = self.pending_timer_error.take() {
            events.push(MediaEvent::TimerError(err));
        }
        if let Err(e) = Protocol::handle_timeout(&mut self.ice, now) {
            events.push(MediaEvent::TimerError(MediaError::Other(format!(
                "ice handle_timeout: {e}"
            ))));
        }
        let peers: Vec<SocketAddr> = self.dtls.get_connections_keys().copied().collect();
        for peer in peers {
            if let Err(e) = self.dtls.handle_timeout(peer, now) {
                events.push(MediaEvent::TimerError(MediaError::Other(format!(
                    "dtls handle_timeout ({peer}): {e}"
                ))));
            }
        }
        if let Some(gather) = &mut self.gather {
            gather.handle_timeout(now);
        }
        if self.gather.as_ref().is_some_and(StunGather::done) {
            self.gather = None;
        }
        self.purge_expired_retired_key(now);
        events
    }

    /// Earliest instant at which [`Self::on_deadline`] has work: the
    /// minimum over the ICE agent, every DTLS association, the STUN gatherer
    /// and the retired-key purge. `None` when nothing is scheduled.
    ///
    /// Takes `&mut self` (a `&self` aggregate is impossible): the upstream
    /// `rtc-ice`/`rtc-stun` `Protocol::poll_timeout` takes `&mut self`.
    pub fn next_deadline(&mut self) -> Option<Instant> {
        fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        }
        // A staged timer error (test seam) is due immediately.
        #[cfg(feature = "test-seams")]
        if self.pending_timer_error.is_some() || self.stuck_timer {
            return Some(Instant::now());
        }
        let mut next = Protocol::poll_timeout(&mut self.ice);
        let peers: Vec<SocketAddr> = self.dtls.get_connections_keys().copied().collect();
        for peer in peers {
            next = earliest(next, self.dtls.poll_timeout(&peer));
        }
        if let Some(g) = &mut self.gather {
            next = earliest(next, g.poll_timeout());
        }
        if let Some((_, purge_at)) = &self.retired_srtp_read {
            next = earliest(next, Some(*purge_at));
        }
        next
    }

    /// RFC 5764 §5.2's retention window on the previous read key
    /// ([`Self::rekey`]) has an end, not just a beginning: once `now` is
    /// past it, drop the retired context so it does not sit around
    /// forever as a permanent second decrypt attempt for garbage traffic.
    fn purge_expired_retired_key(&mut self, now: Instant) {
        if self
            .retired_srtp_read
            .as_ref()
            .is_some_and(|(_, deadline)| now >= *deadline)
        {
            self.retired_srtp_read = None;
        }
    }

    /// The monotonic instant this transport's `epoch` names, as the caller's [`stage::Instant`]: the
    /// conversion every entry point applies to its `now`.
    #[must_use]
    pub fn now_at(&self, now: stage::Instant) -> Instant {
        instant_at(self.epoch, now)
    }

    /// The caller's [`stage::Instant`] for an `Instant` read on this transport's own clock (a deadline
    /// [`Self::next_deadline`] reported, or a caller's own starting instant), on the same epoch
    /// [`Self::now_at`] uses.
    #[must_use]
    pub fn stamp_of(&self, at: Instant) -> stage::Instant {
        stamp_at(self.epoch, at)
    }

    /// The minimum time between two consecutive [`Self::on_deadline`]
    /// calls this transport asks a driver for. A transport whose
    /// [`Self::next_deadline`] keeps naming an instant at or before now (an
    /// ICE/DTLS error state) would otherwise fire `on_deadline`
    /// back-to-back and spin a core; an overdue deadline still fires
    /// immediately on the *first* call, only the *next* is floored.
    #[must_use]
    pub fn timer_floor(&self) -> Duration {
        self.timer_floor
    }

    /// The absolute instant a timer with the deadline `deadline` should
    /// fire: `max(deadline, fired_at + Self::timer_floor())`, or just
    /// `deadline` while no fire has happened (`fired_at` is `None`).
    ///
    /// Absolute, not a duration measured from `fired_at`, so rebuilding a
    /// sleep on every loop iteration cannot push the fire time back — as
    /// long as `fired_at` is the real previous fire carried across
    /// iterations, never "now".
    #[must_use]
    pub fn timer_fire_at(
        &self,
        deadline: Option<Instant>,
        fired_at: Option<stage::Instant>,
    ) -> Option<Instant> {
        deadline.map(|d| {
            let floor = fired_at.map(|l| self.now_at(l) + self.timer_floor());
            floor.map_or(d, |l| d.max(l))
        })
    }

    /// Whether the timer is due at `now`: its deadline has passed and the
    /// [`Self::timer_floor`] from `fired_at` has elapsed. A driver checks
    /// this after one inbound datagram and before reading another, so a
    /// datagram flood cannot postpone an overdue timer.
    #[must_use]
    pub fn timer_due(
        &self,
        deadline: Option<Instant>,
        fired_at: Option<stage::Instant>,
        now: stage::Instant,
    ) -> bool {
        self.timer_fire_at(deadline, fired_at)
            .is_some_and(|at| at <= self.now_at(now))
    }

    /// Stage a [`MediaEvent::TimerError`] to be emitted by the next
    /// [`Self::on_deadline`] (single-fire), in place of a real ICE/DTLS
    /// timer failure. While a staged error is pending, [`Self::next_deadline`]
    /// reports an immediate deadline, so a caller driving off `next_deadline`
    /// reaches the error on its very next timer wake. `#[doc(hidden)]`: a test
    /// seam — a real internal timer failure is not something a caller can
    /// stage through the public API.
    #[doc(hidden)]
    #[cfg(feature = "test-seams")]
    pub fn force_next_timer_error(&mut self, err: impl Into<MediaError>) {
        self.pending_timer_error = Some(err.into());
    }

    /// Stage a perpetually-overdue transport timer (test seam): `next_deadline`
    /// reports an immediate deadline and `on_deadline` is a no-op — the
    /// "stuck transport deadline" the WHEP fairness test needs to prove an
    /// always-ready timer arm cannot starve the silence reap. `#[doc(hidden)]`.
    #[doc(hidden)]
    #[cfg(feature = "test-seams")]
    pub fn force_stuck_timer(&mut self) {
        self.stuck_timer = true;
    }

    /// Feed one inbound UDP datagram from `peer`, demultiplexing it as
    /// STUN/DTLS/SRTP per the `media` module doc and returning whatever
    /// events it produced.
    pub fn handle_datagram(
        &mut self,
        peer: SocketAddr,
        data: &[u8],
        now: stage::Instant,
    ) -> Result<Vec<MediaEvent>, Error> {
        let now = instant_at(self.epoch, now);
        let mut events = Vec::new();
        let Some(&first) = data.first() else {
            return Ok(events);
        };

        if first <= DEMUX_STUN_MAX {
            self.handle_stun_datagram(now, peer, data, &mut events)?;
        } else if (DEMUX_DTLS_MIN..=DEMUX_DTLS_MAX).contains(&first) {
            self.handle_dtls_datagram(now, peer, data, &mut events)?;
        } else if (DEMUX_RTP_MIN..=DEMUX_RTP_MAX).contains(&first) {
            self.handle_srtp_datagram(now, peer, data, &mut events);
        }
        // Any other first byte has no defined meaning on this flow (see the
        // module doc's demux table) and is silently ignored.

        Ok(events)
    }

    /// Whether `data` is a STUN Binding Request the ICE agent would accept as
    /// coming from the peer: `USERNAME` `"{local ufrag}:{remote ufrag}"`
    /// (RFC 8445 §7.2.2) and `MESSAGE-INTEGRITY` keyed with this side's ICE
    /// password (RFC 8445 §6.1.3), the same two checks `rtc-ice`'s own
    /// `agent::mod::handle_inbound` applies before it creates a peer-reflexive
    /// candidate. Exactly the checks that pass here can take a
    /// [`Self::known_remote_addrs`] slot, so a datagram from anyone who does
    /// not hold the negotiated password cannot consume the peer's budget.
    fn check_is_authenticated(&self, data: &[u8]) -> bool {
        let Some(remote) = self.ice.get_remote_credentials() else {
            return false;
        };
        let local = self.ice.get_local_credentials();
        let mut message = Message::new();
        if message.unmarshal_binary(data).is_err()
            || message.typ.method != METHOD_BINDING
            || message.typ.class != CLASS_REQUEST
        {
            return false;
        }
        let Ok(username) = TextAttribute::get_from_as(&message, ATTR_USERNAME) else {
            return false;
        };
        username.text == format!("{}:{}", local.ufrag, remote.ufrag)
            && MessageIntegrity::check(
                &mut message,
                local.pwd.as_bytes(),
                self.crypto_provider.crypto(),
            )
            .is_ok()
    }

    fn handle_stun_datagram(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        data: &[u8],
        events: &mut Vec<MediaEvent>,
    ) -> Result<(), Error> {
        let from_gather_server = self.gather.as_ref().map(StunGather::server) == Some(peer);
        if from_gather_server {
            let srflx = self
                .gather
                .as_mut()
                .expect("checked Some above")
                .handle_datagram(now, self.local_addr, data)?;
            if let Some(mapped) = srflx {
                let candidate = self.add_server_reflexive_candidate(mapped, peer)?;
                events.push(MediaEvent::LocalCandidateGathered(IceCandidate::new(
                    candidate,
                )));
            }
            return Ok(());
        }

        // RFC 8445 §19.5.1 / §6.1.2.5: gate new source addresses against
        // the same cap `add_remote_candidate` enforces, before the datagram
        // ever reaches the ICE agent — see `known_remote_addrs`'s doc for
        // why this is the only place that can be done. An address already
        // admitted (an explicit candidate or a previously admitted STUN
        // source) keeps working unconditionally; only a *new* source
        // address is subject to the cap, and only a check the agent would
        // accept may consume a slot.
        if !self.known_remote_addrs.contains(&peer) {
            if self.known_remote_addrs.len() >= self.max_remote_candidates {
                return Ok(());
            }
            if self.check_is_authenticated(data) {
                self.known_remote_addrs.insert(peer);
            }
        }

        let tagged = TaggedBytesMut {
            now,
            transport: TransportContext {
                local_addr: self.local_addr,
                peer_addr: peer,
                ecn: None,
                transport_protocol: TransportProtocol::UDP,
            },
            message: BytesMut::from(data),
        };
        Protocol::handle_read(&mut self.ice, tagged)
            .map_err(|e| Error::Media(MediaError::Other(format!("ice handle_read: {e}"))))?;

        while let Some(tagged_evt) = Protocol::poll_event(&mut self.ice) {
            let evt = tagged_evt.event;
            if let IceAgentEvent::SelectedCandidatePairChange(_, remote) = &evt {
                self.on_pair_selected(now, remote.addr())?;
            }
            if let Some(mapped) = map_ice_event(evt)? {
                events.push(mapped);
            }
        }
        Ok(())
    }

    /// ICE nominated a pair whose remote address is `remote` (RFC 8445 §6.2.1). RFC 5764 §5's
    /// identity check is only meaningful against the peer ICE actually nominated, so its
    /// address becomes the only source DTLS and media are accepted from, and where outbound
    /// datagrams go; then a first association is dialled if this side is the DTLS client.
    /// A later nomination of another address (an ICE restart after a network change) moves the
    /// live association there without a second handshake.
    fn on_pair_selected(&mut self, now: Instant, remote: SocketAddr) -> Result<(), Error> {
        self.selected_pair_addr = Some(remote);
        if self.srtp_write.is_some() {
            return Ok(());
        }
        self.maybe_start_active_dtls(now, remote)
    }

    /// The address the DTLS endpoint keys the live association under: the one it was
    /// established with, which a later nomination of another address does not change.
    fn dtls_association_key(&self, peer: SocketAddr) -> SocketAddr {
        self.dtls_peer
            .filter(|_| self.srtp_write.is_some())
            .unwrap_or(peer)
    }

    /// [`SetupRole::Active`]: once ICE nominates a candidate pair (the
    /// [`IceAgentEvent::SelectedCandidatePairChange`] that fires the first
    /// time `set_selected_pair` runs — RFC 8445's connectivity-check
    /// result), dial the DTLS handshake to the peer's now-known address.
    ///
    /// A no-op for [`SetupRole::Passive`] (`dtls_client_config` is `None`)
    /// and for a second nomination on the same peer address
    /// (`DtlsEndpoint::connect` only inserts a new association into a
    /// vacant `remote` entry, per its own doc — calling it again on an
    /// address that already has an association is harmless).
    fn maybe_start_active_dtls(
        &mut self,
        now: Instant,
        remote_addr: SocketAddr,
    ) -> Result<(), Error> {
        let Some(client_config) = self.dtls_client_config.clone() else {
            return Ok(());
        };
        self.dtls
            .connect(now, remote_addr, client_config, None)
            .map_err(|e| {
                Error::Media(MediaError::Other(format!(
                    "dtls connect (active/client role): {e}"
                )))
            })?;
        Ok(())
    }

    /// Close the DTLS association with the selected peer: queues a
    /// `close_notify` for [`Self::poll_transmit`] and drops the SRTP contexts.
    pub fn close(&mut self, now: stage::Instant) {
        let now = instant_at(self.epoch, now);
        if let Some(peer) = self.selected_pair_addr {
            self.dtls.stop(now, self.dtls_association_key(peer));
        }
        self.srtp_read = None;
        self.srtp_write = None;
        self.retired_srtp_read = None;
    }

    fn handle_dtls_datagram(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        data: &[u8],
        events: &mut Vec<MediaEvent>,
    ) -> Result<(), Error> {
        // Accept DTLS only from the remote address of the selected ICE
        // candidate pair (RFC 8445 §6.2.1). Before any pair is selected —
        // and from any other address afterwards — drop the datagram with no
        // event: an off-path sender must not be able to open a DTLS
        // association on this port at all, let alone complete one and have
        // its SRTP keys installed (RFC 5764 §5's "establish a DTLS
        // association ... with the ICE-authenticated peer").
        if self.selected_pair_addr != Some(peer) {
            return Ok(());
        }
        if self.srtp_write.is_none()
            && let Some(curve) = super::peer_cert::unsupported_curve_in_datagram(data)
        {
            self.dtls.stop(now, peer);
            return Err(Error::Media(MediaError::UnsupportedCertificateCurve {
                curve,
            }));
        }
        let peer = self.dtls_association_key(peer);
        let dtls_events =
            match self
                .dtls
                .read(now, peer, None::<EcnCodepoint>, BytesMut::from(data))
            {
                Ok(events) => {
                    self.consecutive_bad_dtls_records = 0;
                    events
                }
                Err(e) => {
                    self.consecutive_bad_dtls_records += 1;
                    let association_alive = self.dtls.get_connection_state(peer).is_some();
                    if !association_alive
                        || self.consecutive_bad_dtls_records > self.max_consecutive_bad_dtls_records
                    {
                        self.dtls.stop(now, peer);
                        return Err(Error::Media(MediaError::Other(format!("dtls read: {e}"))));
                    }
                    events.push(MediaEvent::DtlsRecordDiscarded {
                        consecutive: self.consecutive_bad_dtls_records,
                        reason: MediaError::Other(e.to_string()),
                    });
                    return Ok(());
                }
            };
        for ev in dtls_events {
            match ev {
                EndpointEvent::HandshakeComplete => {
                    self.on_dtls_handshake_complete(peer)?;
                    events.push(MediaEvent::DtlsHandshakeComplete);
                }
                EndpointEvent::ApplicationData(_) => {
                    // DTLS application data (e.g. SCTP data channels) is out
                    // of scope for this cut — see the crate README.
                }
                EndpointEvent::PeerClosed => {
                    self.srtp_read = None;
                    self.srtp_write = None;
                    self.retired_srtp_read = None;
                    self.selected_pair_addr = None;
                    events.push(MediaEvent::DtlsClosed);
                }
                // `EndpointEvent` is `#[non_exhaustive]` in rtc-dtls 0.21. An
                // event this crate does not understand is surfaced as an
                // error (never silently dropped, which could stall a
                // handshake the caller thinks is progressing).
                _ => {
                    return Err(Error::Media(MediaError::Other(
                        "unrecognised rtc-dtls endpoint event".to_string(),
                    )));
                }
            }
        }
        Ok(())
    }

    /// Decrypt one inbound SRTP/SRTCP datagram, per RFC 5764 §5.2's
    /// two-key-set reordering rule: try the current `srtp_read` context
    /// first, and only fall back to the retired one (whatever
    /// [`Self::rekey`] most recently retired) — a packet that arrived
    /// late, still keyed under the old master key — if that fails or
    /// there is no current context yet.
    fn handle_srtp_datagram(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        data: &[u8],
        events: &mut Vec<MediaEvent>,
    ) {
        self.purge_expired_retired_key(now);

        if self.selected_pair_addr != Some(peer) {
            events.push(MediaEvent::UnselectedSource { addr: peer });
            return;
        }

        let is_rtcp = data.get(1).is_some_and(|&pt| is_rtcp_packet_type(pt));

        match self
            .srtp_read
            .as_mut()
            .map(|ctx| decrypt_srtp(ctx, is_rtcp, data))
        {
            Some(Ok(event)) => {
                if is_rtcp {
                    self.read_rtcp_count += 1;
                } else {
                    self.read_rtp_count += 1;
                }
                events.push(event);
            }
            Some(Err(current_err)) => {
                // The current context rejected the packet — exactly what
                // §5.2 says to expect from a packet reordered across a
                // rekey, still keyed under the master key `Self::rekey`
                // just retired. Try that before giving up.
                if let Some((ctx, _deadline)) = self.retired_srtp_read.as_mut()
                    && let Ok(event) = decrypt_srtp(ctx, is_rtcp, data)
                {
                    events.push(event);
                    return;
                }
                // Retired didn't save it either (or there wasn't one).
                // Anyone can send a byte in the RFC 5764 §5.1.2 SRTP band
                // (128..=191) to this port — post-handshake, datagrams are
                // accepted from any source address — so this is the
                // EXPECTED outcome for spoofed/garbage traffic, not an
                // exceptional one: surface it as an event (audit run-09
                // W20), not `Err`.
                events.push(MediaEvent::AuthFailure {
                    is_rtcp,
                    reason: MediaError::Other(current_err.to_string()),
                });
            }
            None => {
                // No current context at all (no handshake yet, or
                // mid-rekey) — try the retired one; if that fails too,
                // drop the packet silently, the same tolerance this
                // method always had for "SRTP arrived before the DTLS
                // handshake finished".
                if let Some((ctx, _deadline)) = self.retired_srtp_read.as_mut()
                    && let Ok(event) = decrypt_srtp(ctx, is_rtcp, data)
                {
                    events.push(event);
                }
            }
        }
    }

    /// Install the SRTP keys of a just-completed DTLS association, after
    /// two guards on top of the handshake itself:
    ///
    /// - Defence in depth for RFC 5764 §5 / RFC 8122 §5: re-check the
    ///   association's stored peer certificate against the configured
    ///   remote-fingerprint digest before deriving any key from it, even
    ///   though the verify callback already ran during the handshake.
    /// - Once SRTP keys are installed for a peer, a `HandshakeComplete`
    ///   from a *different* address never replaces them: this method
    ///   returns [`Error::Media`] and installs nothing (the caller sees the
    ///   failure; the live session's keys are untouched). Rekeying is the
    ///   supported way to fresh keys for the same peer — [`Self::rekey`]
    ///   clears the write context first, which re-opens this path for that
    ///   address. A second association completing at a different address is
    ///   by construction not the peer of the live one, so its keys must not
    ///   silently hijack the session (the SRTP contexts would otherwise be
    ///   swapped and the real peer's media would start failing
    ///   authentication).
    fn on_dtls_handshake_complete(&mut self, peer: SocketAddr) -> Result<(), Error> {
        let state = self.dtls.get_connection_state(peer).ok_or_else(|| {
            Error::Media(MediaError::Other(
                "dtls handshake completed but no connection state for peer".to_string(),
            ))
        })?;

        if !peer_cert_fingerprint_ok(&state.peer_certificates, &self.remote_fingerprint_digest) {
            return Err(Error::Media(MediaError::Other(
                "dtls handshake completed but the peer certificate does not match the \
                 configured remote_fingerprint: no SRTP keys installed"
                    .to_string(),
            )));
        }

        if self.srtp_write.is_some() && self.dtls_peer != Some(peer) {
            return Err(Error::Media(MediaError::Other(format!(
                "ignoring dtls handshake completed from {peer}: srtp keys are already installed \
                 for {:?} and are never replaced by another association",
                self.dtls_peer
            ))));
        }

        self.dtls_peer = Some(peer);

        let srtp_profile = to_srtp_profile(state.srtp_protection_profile())?;
        let key_len = srtp_profile.key_len();
        let salt_len = srtp_profile.salt_len();
        let material = state
            .export_keying_material(
                SRTP_KEYING_MATERIAL_LABEL,
                &[],
                KEYING_MATERIAL_DIRECTIONS * (key_len + salt_len),
            )
            .map_err(|e| {
                Error::Media(MediaError::Other(format!(
                    "export srtp keying material: {e}"
                )))
            })?;

        let material = material.as_ref();
        let salt_base = KEYING_MATERIAL_DIRECTIONS * key_len;
        let client_key = &material[0..key_len];
        let server_key = &material[key_len..salt_base];
        let client_salt = &material[salt_base..salt_base + salt_len];
        let server_salt = &material[salt_base + salt_len..][..salt_len];

        let ((read_key, read_salt), (write_key, write_salt)) = select_read_write_material(
            state.is_client(),
            (client_key, client_salt),
            (server_key, server_salt),
        );

        let read_ctx = SrtpContext::new(
            read_key,
            read_salt,
            srtp_profile,
            Some(srtp_replay_protection(self.replay_window)),
            Some(srtcp_replay_protection(self.replay_window)),
            self.crypto_provider.crypto(),
        )
        .map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "build srtp decrypt context: {e}"
            )))
        })?;
        let write_ctx = SrtpContext::new(
            write_key,
            write_salt,
            srtp_profile,
            None,
            None,
            self.crypto_provider.crypto(),
        )
        .map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "build srtp encrypt context: {e}"
            )))
        })?;
        self.srtp_read = Some(read_ctx);
        self.srtp_write = Some(write_ctx);
        Ok(())
    }

    /// Encrypt an outbound RTP packet (RFC 3711) with the write-side SRTP
    /// context built once the DTLS handshake completes, ready to send as a
    /// UDP datagram to the peer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Media`] if the DTLS handshake has not completed yet
    /// (no write context exists) or if `rtc-srtp` itself rejects the
    /// packet.
    pub fn encrypt_rtp(&mut self, packet: &rtp_packet::RtpPacket<'_>) -> Result<Vec<u8>, Error> {
        let ctx = self.srtp_write.as_mut().ok_or_else(|| {
            Error::Media(MediaError::Other(
                "no srtp write context yet: dtls handshake has not completed".to_string(),
            ))
        })?;
        let plaintext = packet
            .try_to_bytes()
            .map_err(|e| Error::Media(MediaError::Other(format!("rtp serialize: {e}"))))?;
        let protected = ctx
            .encrypt_rtp(&plaintext)
            .map_err(|e| Error::Media(MediaError::Other(format!("srtp encrypt: {e}"))))?;
        self.write_rtp_count += 1;
        Ok(protected.to_vec())
    }

    /// Encrypt an outbound RTCP compound packet (RFC 3711 §3.4 / RFC 3550
    /// §6.1) with the same write-side context [`Self::encrypt_rtp`] uses
    /// (RFC 3711 §3.2.1: master keys may be shared between SRTP/SRTCP,
    /// session keys are kept distinct by `rtc-srtp` internally per
    /// §4.3.2's separate labels), ready to send as a UDP datagram to the
    /// peer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Media`] if the DTLS handshake has not completed yet
    /// (no write context exists) or if `rtc-srtp` itself rejects the
    /// packet.
    pub fn encrypt_rtcp(
        &mut self,
        packet: &rtp_packet::rtcp::CompoundPacket,
    ) -> Result<Vec<u8>, Error> {
        let ctx = self.srtp_write.as_mut().ok_or_else(|| {
            Error::Media(MediaError::Other(
                "no srtp write context yet: dtls handshake has not completed".to_string(),
            ))
        })?;
        let plaintext = packet
            .try_to_bytes()
            .map_err(|e| Error::Media(MediaError::Other(format!("rtcp serialize: {e}"))))?;
        let protected = ctx
            .encrypt_rtcp(&plaintext)
            .map_err(|e| Error::Media(MediaError::Other(format!("srtcp encrypt: {e}"))))?;
        self.write_rtcp_count += 1;
        Ok(protected.to_vec())
    }

    /// True once any RFC 3711 §9.2 packet counter for the current key
    /// epoch — write or read, RTP or RTCP — has reached
    /// `MAXIMUM_LIFETIME_PACKETS`. The caller's cue to call
    /// [`Self::rekey`]; [`MediaTransport`] never calls it on its own (it is
    /// sans-IO and has no clock/scheduler of its own to decide "now" with).
    pub fn needs_rekey(&self) -> bool {
        exceeds_maximum_lifetime(self.write_rtp_count)
            || exceeds_maximum_lifetime(self.write_rtcp_count)
            || exceeds_maximum_lifetime(self.read_rtp_count)
            || exceeds_maximum_lifetime(self.read_rtcp_count)
    }

    /// Retire the current SRTP/SRTCP keys and start a fresh DTLS handshake
    /// to replace them — the rekey path RFC 3711 §9.2's `maximum_lifetime`
    /// trigger ([`Self::needs_rekey`]) exists to reach.
    ///
    /// The write context is dropped immediately: RFC 3711 §9.2's
    /// "previously stored and used keys MUST NOT be used again" applies to
    /// sending unconditionally, and until the new handshake completes,
    /// [`Self::encrypt_rtp`]/[`Self::encrypt_rtcp`] will error exactly as
    /// they do before the *first* handshake. The current read context is
    /// **not** dropped — it moves to the retired slot, retained for
    /// `RETIRED_KEY_RETENTION` so [`Self::handle_datagram`] can still
    /// decrypt a packet reordered across the boundary (RFC 5764 §5.2).
    ///
    /// # Which RFC 5764 rekey mechanism this is
    ///
    /// RFC 5764 §4.4 ("Key Usage Limitations") is what this method actually
    /// implements: "When \[`maximum_lifetime`\] is reached, **a new DTLS
    /// session SHOULD be used** to establish replacement keys" — exactly
    /// [`Endpoint::stop`](rtc_dtls::endpoint::Endpoint::stop) followed by a
    /// fresh [`Endpoint::connect`](rtc_dtls::endpoint::Endpoint::connect)
    /// (or wait-for-ClientHello) below. §5.2 ("Rehandshake and Rekey")
    /// separately illustrates an *alternative* mechanism — "a new
    /// handshake over the **existing** DTLS channel" (in-band
    /// renegotiation, same association) — that this method does **not**
    /// use: `rtc-dtls` 0.20.0 — checked directly, both `endpoint.rs`'s
    /// public surface (`connect`/`stop`/`close`/`read`/`write`/
    /// `on_deadline`/`next_deadline`, nothing else) and `conn/mod.rs`
    /// (whose only reference to rehandshaking is a comment citing RFC 6347
    /// §4.1.0's record-sequence-number-overflow rule, implementing only its
    /// "abandon" branch, never its "rehandshake" one) — exposes no API for
    /// it. For [`SetupRole::Active`] this method dials the brand-new
    /// session itself; for [`SetupRole::Passive`], it waits for the peer to
    /// send a fresh ClientHello (the same asymmetry
    /// `maybe_start_active_dtls` already documents for the *first*
    /// handshake). §5.2's actual receiver-side purpose — tolerating packets
    /// reordered across the rekey boundary — is unaffected by *which* of
    /// the two mechanisms produced the new keys, since SRTP/SRTCP packets
    /// carry no DTLS epoch of their own; that guarantee is fully
    /// implemented here via `retired_srtp_read`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Media`] if no DTLS handshake has ever completed
    /// (nothing to rekey), if redialling the fresh handshake
    /// ([`SetupRole::Active`] only) fails, or if this side is
    /// [`SetupRole::Passive`] (audit run-09 W19): `maybe_start_active_dtls`
    /// is a no-op for Passive (it only ever dials out for Active), so tearing
    /// down the association here would leave the Passive side waiting for a
    /// fresh `ClientHello` a browser or OBS peer never sends without a new
    /// SDP offer — silently ending media for good. The caller must instead
    /// drive an ICE restart or SDP renegotiation to get a new DTLS handshake.
    pub fn rekey(&mut self, now: stage::Instant) -> Result<(), Error> {
        let now = instant_at(self.epoch, now);
        let Some(peer) = self.dtls_peer else {
            return Err(Error::Media(MediaError::Other(
                "rekey: no dtls handshake has completed yet; nothing to rekey".to_string(),
            )));
        };
        if self.local_setup == SetupRole::Passive {
            return Err(Error::Media(MediaError::Other(
                "rekey: this side is SetupRole::Passive, which never dials out a new DTLS \
                 session on its own; drive an ICE restart or SDP renegotiation instead"
                    .to_string(),
            )));
        }

        if let Some(old_read) = self.srtp_read.take() {
            self.retired_srtp_read = Some((old_read, now + RETIRED_KEY_RETENTION));
        }
        self.srtp_write = None;
        self.write_rtp_count = 0;
        self.write_rtcp_count = 0;
        self.read_rtp_count = 0;
        self.read_rtcp_count = 0;

        let _ = self.dtls.stop(now, peer);
        self.maybe_start_active_dtls(now, peer)?;
        Ok(())
    }

    fn add_server_reflexive_candidate(
        &mut self,
        mapped: SocketAddr,
        stun_server: SocketAddr,
    ) -> Result<String, Error> {
        let candidate = CandidateServerReflexiveConfig {
            base_config: CandidateConfig {
                network: "udp".to_string(),
                address: mapped.ip().to_string(),
                port: mapped.port(),
                component: 1,
                ..Default::default()
            },
            rel_addr: self.local_addr.ip().to_string(),
            rel_port: self.local_addr.port(),
            url: Some(stun_url(stun_server)),
        }
        .new_candidate_server_reflexive()
        .map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "build server-reflexive candidate: {e}"
            )))
        })?;

        let marshaled = candidate.marshal();
        self.ice.add_local_candidate(candidate).map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "add server-reflexive candidate: {e}"
            )))
        })?;
        Ok(marshaled)
    }
}

/// The colon-hex SHA-256 fingerprint of a DTLS certificate's leaf (RFC 8122
/// §5), the value an SDP `a=fingerprint:sha-256 <this>` carries.
///
/// `#[doc(hidden)]`: the loopback-test counterpart to
/// [`MediaTransport::with_certificate_for_test`] — a caller generating its own
/// certificate must know the fingerprint to signal it *before* construction.
#[doc(hidden)]
#[cfg(feature = "test-seams")]
pub fn certificate_fingerprint(certificate: &Certificate) -> String {
    sha256_fingerprint(certificate.certificate[0].as_ref())
}

/// Decrypt one SRTP or SRTCP datagram with `ctx` and parse the result into
/// the corresponding [`MediaEvent`]. Pulled out of
/// [`MediaTransport::handle_srtp_datagram`] as a free function so that
/// method can try it against the current context and, on failure, the
/// retired one, without duplicating the decrypt-then-parse logic (RFC 3711
/// / RFC 5764 §5.2 — see the `media` module doc's demux/rekey sections).
fn decrypt_srtp(ctx: &mut SrtpContext, is_rtcp: bool, data: &[u8]) -> Result<MediaEvent, Error> {
    if is_rtcp {
        let plaintext = ctx
            .decrypt_rtcp(data)
            .map_err(|e| Error::Media(MediaError::Other(format!("srtcp decrypt: {e}"))))?;
        // Authentication already passed above. `rtp_packet::rtcp::CompoundPacket`
        // now decodes RFC 4585/3611 feedback (and RFC 5506 Reduced-Size RTCP)
        // via `RtcpPacket::Unknown`, so a parse failure from here on means the
        // plaintext genuinely isn't a well-formed RTCP compound packet, not a
        // forged or corrupt datagram — see [`MediaEvent::RtcpUnsupported`].
        Ok(match rtp_packet::rtcp::CompoundPacket::parse(&plaintext) {
            Ok(compound) => MediaEvent::Rtcp(compound),
            Err(e) => MediaEvent::RtcpUnsupported(e),
        })
    } else {
        let plaintext = ctx
            .decrypt_rtp(data)
            .map_err(|e| Error::Media(MediaError::Other(format!("srtp decrypt: {e}"))))?;
        let pkt = rtp_packet::RtpPacket::parse(&plaintext)
            .map_err(|e| Error::Media(MediaError::Other(format!("rtp parse: {e}"))))?;
        Ok(MediaEvent::Rtp(DecryptedRtp {
            marker: pkt.marker,
            payload_type: pkt.payload_type,
            sequence_number: pkt.sequence_number.get(),
            timestamp: pkt.timestamp,
            ssrc: pkt.ssrc.get(),
            csrc: pkt.csrc.clone(),
            extension: pkt.extension.map(|ext| DecryptedRtpExtension {
                profile_id: ext.profile_id,
                data: Bytes::copy_from_slice(ext.data),
            }),
            payload: Bytes::copy_from_slice(pkt.payload),
        }))
    }
}

fn map_ice_event(evt: IceAgentEvent) -> Result<Option<MediaEvent>, Error> {
    match evt {
        IceAgentEvent::ConnectionStateChange(state) => {
            let mapped = match state {
                rtc_ice::state::ConnectionState::Unspecified => IceConnectionState::Unspecified,
                rtc_ice::state::ConnectionState::New => IceConnectionState::New,
                rtc_ice::state::ConnectionState::Checking => IceConnectionState::Checking,
                rtc_ice::state::ConnectionState::Connected => IceConnectionState::Connected,
                rtc_ice::state::ConnectionState::Completed => IceConnectionState::Completed,
                rtc_ice::state::ConnectionState::Failed => IceConnectionState::Failed,
                rtc_ice::state::ConnectionState::Disconnected => IceConnectionState::Disconnected,
                rtc_ice::state::ConnectionState::Closed => IceConnectionState::Closed,
                _ => IceConnectionState::Unspecified,
            };
            Ok(Some(MediaEvent::IceStateChanged(mapped)))
        }
        IceAgentEvent::SelectedCandidatePairChange(..) | IceAgentEvent::RoleChange(_) => Ok(None),
        // `Event` is `#[non_exhaustive]` in rtc-ice 0.21. An unknown event is
        // surfaced as an error, never silently dropped.
        _ => Err(Error::Media(MediaError::Other(
            "unrecognised rtc-ice event".to_string(),
        ))),
    }
}

/// A `(master_key, master_salt)` pair sliced from the RFC 5764 §4.2
/// exporter's output.
type KeyMaterial<'a> = (&'a [u8], &'a [u8]);

/// RFC 5764 §4.2: which of the exporter's four `(master_key, master_salt)`
/// pairs a side reads inbound traffic with vs. writes outbound traffic
/// with, given whether this side is the DTLS client.
///
/// > the server MUST only use \[`client_write_*`\] keys to decrypt inbound
/// > traffic ... the client MUST only use \[`server_write_*`\] keys to
/// > decrypt inbound traffic
///
/// i.e. each side reads with the *other* side's write material and writes
/// with its *own*. Returns `(read, write)`.
fn select_read_write_material<'a>(
    is_client: bool,
    client: KeyMaterial<'a>,
    server: KeyMaterial<'a>,
) -> (KeyMaterial<'a>, KeyMaterial<'a>) {
    if is_client {
        (server, client)
    } else {
        (client, server)
    }
}

fn to_srtp_profile(profile: SrtpProtectionProfile) -> Result<ProtectionProfile, Error> {
    match profile {
        SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_80 => {
            Ok(ProtectionProfile::Aes128CmHmacSha1_80)
        }
        SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_32 => {
            Ok(ProtectionProfile::Aes128CmHmacSha1_32)
        }
        SrtpProtectionProfile::Srtp_Aead_Aes_128_Gcm => Ok(ProtectionProfile::AeadAes128Gcm),
        SrtpProtectionProfile::Srtp_Aead_Aes_256_Gcm => Ok(ProtectionProfile::AeadAes256Gcm),
        other => Err(Error::Media(MediaError::Other(format!(
            "negotiated an unsupported SRTP protection profile: {other:?}"
        )))),
    }
}

/// The RFC 8122 certificate fingerprint: the SHA-256 digest of the DER
/// certificate, colon-hex formatted (e.g. `AB:CD:...`), matching the value
/// expected after `a=fingerprint:sha-256 ` in SDP.
fn sha256_fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    /// The feature-selected default `rtc-crypto` provider (ring), as
    /// `MediaTransport::new` resolves it.
    fn test_crypto() -> Arc<dyn RTCCryptoProvider> {
        default_provider().expect("default crypto provider")
    }

    use super::*;

    /// The test's own monotonic reading, a second past the transport's epoch.
    fn test_bounds() -> MediaTransportBounds {
        MediaTransportBounds {
            epoch: Instant::now(),
            max_remote_candidates: MAX_REMOTE_CANDIDATES,
            timer_floor: core::time::Duration::from_millis(1),
            replay_window: MIN_REPLAY_WINDOW,
            max_consecutive_bad_dtls_records: 8,
        }
    }

    fn test_now() -> stage::Instant {
        stage::Instant::from_micros(TEST_EPOCH_ELAPSED_US)
    }

    const TEST_EPOCH_ELAPSED_US: u64 = 1_000_000;

    #[test]
    fn transport_presets_pin_the_server_and_headend_values() {
        use broadcast_core::Profile;
        let epoch = Instant::now();
        let server = MediaTransportBounds::for_profile(Profile::Server, epoch);
        assert_eq!(server.epoch, epoch);
        assert_eq!(server.max_remote_candidates, MAX_REMOTE_CANDIDATES);
        assert_eq!(server.timer_floor, Duration::from_millis(10));
        assert_eq!(server.replay_window, 256);
        let headend = MediaTransportBounds::for_profile(Profile::Headend, epoch);
        assert_eq!(headend.max_remote_candidates, 256);
        assert_eq!(headend.replay_window, 512);
    }

    #[test]
    fn transport_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let epoch = Instant::now();
        let values = Profile::ALL.map(|p| {
            let l = MediaTransportBounds::for_profile(p, epoch);
            [
                l.max_remote_candidates,
                l.replay_window,
                l.max_consecutive_bad_dtls_records,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }

    #[test]
    fn timers_are_scheduled_from_the_callers_epoch_not_the_clock() {
        let epoch = Instant::now()
            .checked_sub(Duration::from_secs(3600))
            .expect("an hour ago is representable");
        let mut mt = MediaTransport::new(
            test_config(SetupRole::Passive),
            test_now(),
            MediaTransportBounds {
                epoch,
                timer_floor: core::time::Duration::from_millis(1),
                ..test_bounds()
            },
        )
        .expect("Passive role must build");
        let due = mt.next_deadline().expect("ICE schedules a timer");
        assert!(
            due < Instant::now(),
            "{due:?} is not from the caller's epoch"
        );
    }

    #[test]
    fn the_timer_floor_is_the_callers() {
        let mt = MediaTransport::new(
            test_config(SetupRole::Passive),
            test_now(),
            MediaTransportBounds {
                timer_floor: Duration::from_millis(7),
                ..test_bounds()
            },
        )
        .expect("Passive role must build");
        assert_eq!(mt.timer_floor(), Duration::from_millis(7));
    }

    #[test]
    fn a_bound_that_cannot_work_is_refused_when_the_transport_is_built() {
        let refused = |bounds: MediaTransportBounds| {
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), bounds).err()
        };
        assert!(matches!(
            refused(MediaTransportBounds {
                timer_floor: Duration::ZERO,
                ..test_bounds()
            }),
            Some(Error::Media(MediaError::InvalidBounds {
                field: "timer_floor",
                ..
            }))
        ));
        assert!(matches!(
            refused(MediaTransportBounds {
                max_remote_candidates: 0,
                ..test_bounds()
            }),
            Some(Error::Media(MediaError::InvalidBounds {
                field: "max_remote_candidates",
                ..
            }))
        ));
        assert!(
            refused(MediaTransportBounds {
                timer_floor: Duration::from_nanos(1),
                max_remote_candidates: 1,
                ..test_bounds()
            })
            .is_none()
        );
    }

    #[test]
    fn setup_role_display_matches_sdp_token() {
        assert_eq!(SetupRole::Active.to_string(), "active");
        assert_eq!(SetupRole::Passive.to_string(), "passive");
        assert_eq!(SetupRole::ActPass.to_string(), "actpass");
    }

    #[test]
    fn fingerprint_is_colon_hex_sha256() {
        // A fixed input so the expected digest can be checked against an
        // independently computed SHA-256 (verifies formatting, not a live
        // certificate).
        let fp = sha256_fingerprint(b"");
        // SHA-256("") is the well-known empty-string digest.
        assert_eq!(
            fp,
            "E3:B0:C4:42:98:FC:1C:14:9A:FB:F4:C8:99:6F:B9:24:27:AE:41:E4:64:9B:93:4C:A4:95:99:1B:78:52:B8:55"
        );
    }

    /// A well-formed SHA-256 fingerprint (RFC 8122 §5) that matches no
    /// certificate any test generates — the placeholder for configs whose
    /// handshake is never expected to complete, or which swap in each
    /// peer's real digest via same-module access (see the loopback tests).
    const DUMMY_REMOTE_FINGERPRINT: &str = "sha-256 \
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:\
99:aa:bb:cc:dd:ee:ff";

    fn test_config(local_setup: SetupRole) -> MediaTransportConfig {
        // RFC 8445 §5.3: ufrag >= 24 bits (4 chars), pwd >= 128 bits (22
        // chars) of ICE-char. `rtc-ice` enforces the ufrag minimum at
        // construction, which is why these are longer than the crate's
        // pre-existing "u"/"p" placeholders (those never actually built an
        // agent far enough to hit the check, since `SetupRole::Active`
        // always errored out first).
        MediaTransportConfig {
            local_addr: "127.0.0.1:0".parse().unwrap(),
            local_ice_ufrag: "localufrag0".into(),
            local_ice_pwd: "localicepassword1234567".into(),
            remote_ice_ufrag: "remoteufrag0".into(),
            remote_ice_pwd: "remoteicepassword123456".into(),
            is_controlling: false,
            local_setup,
            stun_server: None,
            remote_fingerprint: DUMMY_REMOTE_FINGERPRINT.into(),
        }
    }

    /// Review-focus 5 (clock half): `new` used to read the wall clock three times. Built at a `now`
    /// one hour in the FUTURE, every deadline must be at or after that `now`; a wall-clock read would
    /// put the ICE agent's first timer about an hour earlier.
    #[test]
    fn a_transport_schedules_from_the_supplied_now_not_the_wall_clock() {
        let t0 = stage::Instant::from_micros(
            test_now().as_micros() + 3_600 * broadcast_core::units::MICROS_PER_SEC,
        );
        let mut cfg = test_config(SetupRole::Active);
        cfg.stun_server = Some("127.0.0.1:3478".parse().unwrap());
        let mut mt = MediaTransport::new(cfg, t0, test_bounds()).unwrap();
        let d = mt
            .next_deadline()
            .expect("ICE connectivity checks and the STUN gatherer have timers");
        assert!(
            d >= mt.now_at(t0),
            "deadline is {:?} BEFORE the supplied now",
            mt.now_at(t0) - d
        );
        assert!(
            d <= mt.now_at(t0) + Duration::from_secs(30),
            "and within a sane retransmission horizon"
        );
    }

    #[test]
    fn poll_timeout_always_moves_forward_so_a_driver_cannot_spin() {
        let t0 = test_now();
        let mut cfg = test_config(SetupRole::Active);
        cfg.stun_server = Some("127.0.0.1:3478".parse().unwrap());
        let mut mt = MediaTransport::new(cfg, t0, test_bounds()).unwrap();
        let mut last = mt.now_at(t0);
        for _ in 0..6 {
            let Some(d) = mt.next_deadline() else { return };
            assert!(d >= last, "deadline went backwards");
            let _ = mt.on_deadline(mt.stamp_of(d));
            while mt.poll_transmit().is_some() {}
            let next = mt.next_deadline();
            assert!(
                next.is_none_or(|n| n > d),
                "on_deadline({d:?}) left a deadline that is not in the future: {next:?}"
            );
            last = d;
        }
    }

    #[test]
    fn local_candidates_lists_the_host_candidate_as_an_attribute_body() {
        let cfg = test_config(SetupRole::Passive);
        let addr = cfg.local_addr;
        let mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
        let c = mt.local_candidates();
        assert_eq!(c.len(), 1);
        assert!(
            c[0].contains(&format!("{} {} typ host", addr.ip(), addr.port())),
            "{}",
            c[0]
        );
        assert!(!c[0].starts_with("candidate:") && !c[0].starts_with("a="));
    }

    // -----------------------------------------------------------------------
    // Gathered-candidate marshalling (RFC 8445 §5.1.1/§5.1.2). The line
    // below is what the SDP `a=candidate` carries, so every configured field
    // must reach it: deleting any `CandidateConfig` field initialiser (the
    // audit-22 mutants) leaves an empty network/address, a zero port or
    // component `0` in the line.
    // -----------------------------------------------------------------------

    #[test]
    fn the_host_candidate_line_carries_component_one_and_the_local_address() {
        let cfg = test_config(SetupRole::Passive);
        let addr = cfg.local_addr;
        let mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
        let c = mt.local_candidates();
        let fields: Vec<&str> = c[0].split_whitespace().collect();
        // `<foundation> <component> <transport> <priority> <address> <port>
        // typ <type>` (rtc-ice's `Candidate::marshal`).
        assert_eq!(fields[1], "1", "component must be 1: {}", c[0]);
        assert_eq!(fields[2], "udp", "{}", c[0]);
        assert_eq!(fields[4], addr.ip().to_string(), "{}", c[0]);
        assert_eq!(fields[5], addr.port().to_string(), "{}", c[0]);
        assert_eq!(fields[6], "typ", "{}", c[0]);
        assert_eq!(fields[7], "host", "{}", c[0]);
    }

    #[test]
    fn a_gathered_server_reflexive_candidate_carries_the_mapped_address() {
        let cfg = test_config(SetupRole::Passive);
        let local = cfg.local_addr;
        let mut mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
        let mapped: SocketAddr = "203.0.113.9:51000".parse().unwrap();
        let stun_server: SocketAddr = "192.0.2.1:3478".parse().unwrap();

        let line = mt
            .add_server_reflexive_candidate(mapped, stun_server)
            .expect("a mapped address builds an srflx candidate");
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(fields[1], "1", "component must be 1: {line}");
        assert_eq!(fields[2], "udp", "{line}");
        assert_eq!(fields[4], "203.0.113.9", "{line}");
        assert_eq!(fields[5], "51000", "{line}");
        assert_eq!(fields[7], "srflx", "{line}");
        assert!(
            line.contains(&format!("raddr {} rport {}", local.ip(), local.port())),
            "the related address is this side's base: {line}"
        );

        let gathered = mt.local_candidates();
        assert_eq!(gathered.len(), 2, "{gathered:?}");
        assert!(gathered.contains(&line), "{gathered:?}");
    }

    #[test]
    fn the_agent_accepts_only_the_configured_candidate_types() {
        // The transport configures Host + ServerReflexive; a Relay local
        // candidate must be refused (rtc-ice filters on `candidate_types`),
        // while a server-reflexive one is accepted. Bite test: dropping the
        // `candidate_types` initialiser falls back to rtc-ice's default
        // (which includes Relay), so the relay candidate would be admitted.
        use rtc_ice::candidate::candidate_relay::CandidateRelayConfig;

        let cfg = test_config(SetupRole::Passive);
        let mut mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
        let relay = CandidateRelayConfig {
            base_config: CandidateConfig {
                network: "udp".to_string(),
                address: "198.51.100.20".to_string(),
                port: 5000,
                component: 1,
                ..Default::default()
            },
            rel_addr: "127.0.0.1".to_string(),
            rel_port: 41000,
            url: None,
        }
        .new_candidate_relay()
        .unwrap();
        assert!(
            !mt.ice.add_local_candidate(relay).unwrap(),
            "a relay candidate is outside the configured candidate types"
        );

        let mapped: SocketAddr = "198.51.100.7:62000".parse().unwrap();
        let line = mt
            .add_server_reflexive_candidate(mapped, "192.0.2.1:3478".parse().unwrap())
            .unwrap();
        assert!(mt.local_candidates().contains(&line));
    }

    /// Audit-22 #3009: the SDP `a=fingerprint` line (RFC 8122 §5) is read
    /// from here; an empty or constant value breaks every handshake while a
    /// loopback pair (both sides reading the same function) still matches.
    #[test]
    fn local_fingerprint_is_the_certificates_colon_hex_sha256() {
        let cfg = test_config(SetupRole::Passive);
        let cert = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let expected = sha256_fingerprint(cert.certificate[0].as_ref());
        let mt = transport_with_certificate(cfg, cert, MAX_REMOTE_CANDIDATES);

        let fingerprint = mt.local_fingerprint();
        assert_eq!(fingerprint, expected);
        assert_eq!(fingerprint.split(':').count(), 32, "{fingerprint}");
        assert!(
            fingerprint
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':'),
            "{fingerprint}"
        );
    }

    #[test]
    fn ice_candidate_as_str_and_display_are_the_marshalled_line() {
        let line = "0 1 udp 2130706431 127.0.0.1 54321 typ host";
        let candidate = IceCandidate::new(line.to_string());
        assert_eq!(candidate.as_str(), line);
        assert_eq!(candidate.to_string(), line);
        assert_eq!(IceCandidate::from(line).as_str(), line);
    }

    #[cfg(feature = "test-seams")]
    #[test]
    fn certificate_fingerprint_is_sha256_of_the_leaf_der() {
        let cert = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let der = cert.certificate[0].as_ref();
        let digest = Sha256::digest(der);
        let expected = digest
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(certificate_fingerprint(&cert), expected);
    }

    #[test]
    fn new_rejects_malformed_remote_fingerprint() {
        for bad in ["md5 00:11", "sha-256 00:11", "", "sha-256"] {
            let mut cfg = test_config(SetupRole::Passive);
            cfg.remote_fingerprint = bad.to_string();
            match MediaTransport::new(cfg, test_now(), test_bounds()) {
                Err(Error::Media(MediaError::Other(_))) => {}
                Err(other) => panic!("expected Error::Media for {bad:?}, got {other:?}"),
                Ok(_) => panic!("remote_fingerprint {bad:?} must be rejected by new()"),
            }
        }
    }

    #[test]
    fn parse_fingerprint_value_accepts_case_insensitive_sha256() {
        // Bite test: drop the `eq_ignore_ascii_case` (exact match) or the
        // per-byte `from_str_radix`, and one of these arms fails.
        let expected = [
            0xab, 0xcd, 0xef, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa,
            0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
            0x0a, 0x0b, 0x0c, 0x0d,
        ];
        let upper = "SHA-256 AB:CD:EF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:\
                     DD:EE:FF:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D";
        let lower = upper.to_ascii_lowercase();
        assert_eq!(parse_fingerprint_value(upper).unwrap(), expected);
        assert_eq!(parse_fingerprint_value(&lower).unwrap(), expected);

        // Rejections: wrong token, missing digest, wrong byte count,
        // non-hex digits.
        for bad in [
            "md5 AB:CD",
            "sha-256",
            "sha-256 AB:CD",
            "sha-256 AB:CD:",
            "sha-256 ABCD",
            "sha-256 ZZ:CD:EF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:\
             DD:EE:FF:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D",
        ] {
            assert!(
                matches!(parse_fingerprint_value(bad), Err(msg) if msg.contains("remote_fingerprint")),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn digests_equal_is_length_strict_and_orderly() {
        let a = [1u8; 32];
        assert!(digests_equal(&a, &[1u8; 32]));
        assert!(!digests_equal(&a, &[2u8; 32]));
        assert!(!digests_equal(&a, &[1u8; 31]));
    }

    const SDP_HEAD: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n";

    #[test]
    fn parse_remote_fingerprint_media_beats_session() {
        let sdp = format!(
            "{SDP_HEAD}a=fingerprint:sha-256 AA\r\nm=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 BB\r\n"
        );
        assert_eq!(
            parse_remote_fingerprint(&sdp).as_deref(),
            Some("sha-256 BB")
        );
        let sdp = format!("{SDP_HEAD}a=fingerprint:sha-256 AA \r\nm=audio 9 RTP/AVP 0\r\n");
        assert_eq!(
            parse_remote_fingerprint(&sdp).as_deref(),
            Some("sha-256 AA"),
            "trailing space tolerated"
        );
        assert_eq!(parse_remote_fingerprint(SDP_HEAD), None);
    }

    #[test]
    fn a_malformed_media_fingerprint_is_not_skipped_for_the_session_level_one() {
        let sdp = format!(
            "{SDP_HEAD}a=fingerprint:sha-256 AA\r\nm=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 not-hex\r\n"
        );
        assert_eq!(parse_remote_fingerprint(&sdp), None);
    }

    #[test]
    fn parse_remote_fingerprint_takes_the_first_media_section_of_a_bundle() {
        let sdp = format!(
            "{SDP_HEAD}m=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 11\r\nm=video 9 RTP/AVP 96\r\na=fingerprint:sha-256 22\r\n"
        );
        assert_eq!(
            parse_remote_fingerprint(&sdp).as_deref(),
            Some("sha-256 11")
        );
    }

    #[test]
    fn parse_remote_fingerprint_normalises_through_the_typed_attribute() {
        let sdp = format!("{SDP_HEAD}a=fingerprint:SHA-256 ab:cd:0f\r\n");
        assert_eq!(
            parse_remote_fingerprint(&sdp).as_deref(),
            Some("sha-256 AB:CD:0F")
        );
    }

    #[test]
    fn something_that_is_not_an_sdp_has_no_fingerprint() {
        assert_eq!(parse_remote_fingerprint("not sdp at all"), None);
        assert_eq!(
            parse_remote_fingerprint("v=0\r\n"),
            None,
            "an SDP without o=/s=/t= is not a session"
        );
    }

    #[test]
    fn a_colonless_32_byte_digest_is_accepted_like_the_typed_attribute_does() {
        let hex = "AB".repeat(32);
        assert_eq!(
            parse_fingerprint_value(&format!("sha-256 {hex}")).unwrap(),
            [0xAB; 32]
        );
        assert!(
            matches!(
                parse_fingerprint_value(&format!("sha-256 {}", "AB".repeat(31))),
                Err(msg) if msg.contains("exactly 32 bytes")
            ),
            "31 bytes"
        );
    }

    #[test]
    fn stun_urls_bracket_ipv6_and_keep_the_port() {
        assert_eq!(
            stun_url("192.0.2.1:3478".parse().unwrap()),
            "stun:192.0.2.1:3478"
        );
        assert_eq!(
            stun_url("[2001:db8::1]:3478".parse().unwrap()),
            "stun:[2001:db8::1]:3478"
        );
    }

    #[test]
    fn rejects_actpass_setup_role() {
        match MediaTransport::new(test_config(SetupRole::ActPass), test_now(), test_bounds()) {
            Err(Error::Media(MediaError::Other(_))) => {}
            Err(other) => panic!("expected Error::Media, got {other:?}"),
            Ok(_) => panic!("expected an error for local_setup: ActPass"),
        }
    }

    #[test]
    fn accepts_active_setup_role() {
        // Issue #948 item 2: SetupRole::Active used to be rejected
        // unconditionally. `Endpoint::connect` (rtc-dtls) genuinely
        // supports the DTLS-client role sans-IO, so this must now build.
        let mt = MediaTransport::new(test_config(SetupRole::Active), test_now(), test_bounds())
            .expect("Active (DTLS client) role must now be buildable");
        assert!(
            mt.dtls_client_config.is_some(),
            "Active role must retain a client handshake config for maybe_start_active_dtls"
        );
    }

    #[test]
    fn accepts_passive_setup_role_with_no_client_config() {
        let mt = MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
            .expect("Passive (DTLS server) role must still build");
        assert!(
            mt.dtls_client_config.is_none(),
            "Passive role must never dial out, so it must retain no client handshake config"
        );
    }

    #[test]
    fn add_remote_candidate_enforces_max_cap() {
        // RFC 8445 §6.1.2.5: the candidate-pair cap MUST be enforced. Feed
        // more than MAX_REMOTE_CANDIDATES distinct, well-formed host
        // candidate lines and check every one past the cap is rejected, and
        // that the transport's admitted count never exceeds the cap.
        let mut mt =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .expect("Passive role must build");

        let extra = 5;
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for i in 0..(MAX_REMOTE_CANDIDATES + extra) {
            // Distinct port per candidate so none is treated as a duplicate
            // by the ICE agent itself (which would otherwise mask the cap).
            let port = 10_000 + i as u16;
            let line = format!("1 1 udp 2130706431 127.0.0.1 {port} typ host");
            match mt.add_remote_candidate(&line) {
                Ok(()) => accepted += 1,
                Err(Error::Media(MediaError::Other(_))) => rejected += 1,
                Err(other) => panic!("unexpected error variant: {other:?}"),
            }
        }

        assert_eq!(
            accepted, MAX_REMOTE_CANDIDATES,
            "exactly MAX_REMOTE_CANDIDATES candidates must be admitted"
        );
        assert_eq!(
            rejected, extra,
            "every candidate past the cap must be rejected, not silently dropped"
        );
        assert_eq!(
            mt.remote_candidate_count, MAX_REMOTE_CANDIDATES,
            "the transport's admitted remote-candidate count must never exceed the cap"
        );
    }

    #[test]
    fn add_remote_candidate_honours_a_smaller_configured_cap() {
        // RFC 8445 §6.1.2.5 requires the limit to be configurable, not just
        // a fixed default: a caller that sets a stricter
        // `max_remote_candidates` than [`MAX_REMOTE_CANDIDATES`] must have
        // it enforced, not silently widened back to the default.
        let config = test_config(SetupRole::Passive);
        let small_cap = 3;
        let mut mt = MediaTransport::new(
            config,
            test_now(),
            MediaTransportBounds {
                max_remote_candidates: small_cap,
                timer_floor: core::time::Duration::from_millis(1),
                ..test_bounds()
            },
        )
        .expect("Passive role must build");

        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for i in 0..(small_cap + 2) {
            let port = 20_000 + i as u16;
            let line = format!("1 1 udp 2130706431 127.0.0.1 {port} typ host");
            match mt.add_remote_candidate(&line) {
                Ok(()) => accepted += 1,
                Err(Error::Media(MediaError::Other(_))) => rejected += 1,
                Err(other) => panic!("unexpected error variant: {other:?}"),
            }
        }

        assert_eq!(
            accepted, small_cap,
            "exactly the configured cap must be admitted, not MAX_REMOTE_CANDIDATES"
        );
        assert_eq!(
            rejected, 2,
            "every candidate past the configured cap must be rejected"
        );
        assert_eq!(mt.remote_candidate_count, small_cap);
    }

    // -----------------------------------------------------------------------
    // RFC 5764 §4.2 read/write key-material selection (item 1: outbound
    // SRTP). Bite test: swap the `if is_client` branches in
    // `select_read_write_material`, this test fails (both assertions
    // invert); restore, it passes again.
    // -----------------------------------------------------------------------

    #[test]
    fn read_write_material_selection_matches_rfc5764_4_2() {
        let client = (&b"CLIENT_KEY______"[..], &b"CLIENT_SALT___"[..]);
        let server = (&b"SERVER_KEY______"[..], &b"SERVER_SALT___"[..]);

        // We are the DTLS server (is_client = false): decrypt what the
        // client wrote, encrypt with our own (server) write material.
        let (read, write) = select_read_write_material(false, client, server);
        assert_eq!(read, client, "server must decrypt with client_write_*");
        assert_eq!(write, server, "server must encrypt with server_write_*");

        // We are the DTLS client (is_client = true): decrypt what the
        // server wrote, encrypt with our own (client) write material.
        let (read, write) = select_read_write_material(true, client, server);
        assert_eq!(read, server, "client must decrypt with server_write_*");
        assert_eq!(write, client, "client must encrypt with client_write_*");
    }

    // -----------------------------------------------------------------------
    // SRTP protection-profile mapping (RFC 5764 §4.1.2, RFC 7714 §8/§14).
    // Bite test: making `to_srtp_profile` return `Ok(Default::default())`
    // (the audit-22 mutant) hands every negotiated profile
    // `Aes128CmHmacSha1_80`, so the AEAD profiles' key/salt lengths no
    // longer match the exporter slices below and this table fails.
    // -----------------------------------------------------------------------

    #[test]
    fn srtp_profile_mapping_covers_every_negotiable_profile() {
        let cases = [
            (
                SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_80,
                ProtectionProfile::Aes128CmHmacSha1_80,
                16usize,
                14usize,
            ),
            (
                SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_32,
                ProtectionProfile::Aes128CmHmacSha1_32,
                16,
                14,
            ),
            (
                SrtpProtectionProfile::Srtp_Aead_Aes_128_Gcm,
                ProtectionProfile::AeadAes128Gcm,
                16,
                12,
            ),
            (
                SrtpProtectionProfile::Srtp_Aead_Aes_256_Gcm,
                ProtectionProfile::AeadAes256Gcm,
                32,
                12,
            ),
        ];
        for (negotiated, expected, key_len, salt_len) in cases {
            let mapped = to_srtp_profile(negotiated).expect("a supported profile");
            assert_eq!(mapped as u16, expected as u16, "{negotiated:?}");
            assert_eq!(mapped.key_len(), key_len, "{negotiated:?}");
            assert_eq!(mapped.salt_len(), salt_len, "{negotiated:?}");
        }
        assert!(
            to_srtp_profile(SrtpProtectionProfile::Unsupported).is_err(),
            "an unnegotiable profile must be refused, never mapped to a default"
        );
    }

    // -----------------------------------------------------------------------
    // ICE connection-state mapping. Bite test: deleting any arm of the inner
    // `match` (the audit-22 mutants) makes that state report
    // `IceConnectionState::Unspecified` through the wildcard arm, so the host
    // never learns a peer failed or disconnected.
    // -----------------------------------------------------------------------

    #[test]
    fn every_ice_connection_state_maps_to_its_own_variant() {
        use rtc_ice::state::ConnectionState as Raw;

        let cases = [
            (Raw::Unspecified, "Unspecified"),
            (Raw::New, "New"),
            (Raw::Checking, "Checking"),
            (Raw::Connected, "Connected"),
            (Raw::Completed, "Completed"),
            (Raw::Failed, "Failed"),
            (Raw::Disconnected, "Disconnected"),
            (Raw::Closed, "Closed"),
        ];
        for (raw, expected_name) in cases {
            let mapped = map_ice_event(IceAgentEvent::ConnectionStateChange(raw))
                .expect("a state change is not an error")
                .expect("a state change is reported, not swallowed");
            let MediaEvent::IceStateChanged(state) = mapped else {
                panic!("{raw:?} must map to IceStateChanged, got {mapped:?}");
            };
            assert_eq!(state.name(), expected_name, "{raw:?} mapped to {state:?}");
        }
    }

    #[test]
    fn ice_connection_state_names_are_pinned() {
        let cases = [
            (IceConnectionState::Unspecified, "Unspecified"),
            (IceConnectionState::New, "New"),
            (IceConnectionState::Checking, "Checking"),
            (IceConnectionState::Connected, "Connected"),
            (IceConnectionState::Completed, "Completed"),
            (IceConnectionState::Failed, "Failed"),
            (IceConnectionState::Disconnected, "Disconnected"),
            (IceConnectionState::Closed, "Closed"),
        ];
        for (state, name) in cases {
            assert_eq!(state.name(), name);
            assert_eq!(state.to_string(), name);
        }
    }

    // -----------------------------------------------------------------------
    // RFC 5761 §4 RTCP-mux demux (item 3). Bite test: change
    // `RTCP_MUX_TYPE_MAX` back to 223, `type_230_in_should_last_resort_
    // band_is_rtcp` fails; restore to 254, it passes.
    // -----------------------------------------------------------------------

    #[test]
    fn currently_registered_rtcp_types_are_rtcp() {
        // SR, RR, SDES, BYE, APP, RTPFB, PSFB, XR, AVB, RTPS — the IANA
        // registry's live allocations, all inside [192, 223].
        for pt in [200u8, 201, 202, 203, 204, 205, 206, 207, 208, 209] {
            assert!(
                is_rtcp_packet_type(pt),
                "RTCP type {pt} must classify as RTCP"
            );
        }
    }

    #[test]
    fn marked_dynamic_rtp_payload_types_are_not_rtcp() {
        // REGRESSION GUARD (issue #948 item 3). The demux was briefly widened
        // to RFC 5761 §4's [224, 254] last-resort RTCP band. That routed real
        // RTP to `decrypt_rtcp`: a dynamic payload type in 96..=126 with the
        // marker bit set lands in exactly that range.
        //
        // Opus at PT 111 with M=1 is `0x80 | 111 == 239` — the precise packet
        // shape this crate verified decrypting from a live browser. Widening
        // broke it.
        for pt in 96u8..=126 {
            let byte1 = 0x80 | pt; // marker bit set
            assert!(
                !is_rtcp_packet_type(byte1),
                "marked RTP PT {pt} (byte1 {byte1}) must classify as RTP, not RTCP"
            );
        }
    }

    #[test]
    fn unmarked_dynamic_rtp_payload_type_is_not_rtcp() {
        // byte1 == 96 is RTP with M=0, PT=96 (a common dynamic payload
        // type) — must never be swept into the widened RTCP band.
        assert!(
            !is_rtcp_packet_type(96),
            "an unmarked RTP payload-type byte must not classify as RTCP"
        );
    }

    #[test]
    fn band_1_to_191_is_deliberately_excluded_from_rtcp() {
        // See RTCP_MUX_TYPE_MIN/MAX's doc: folding this band in would
        // misclassify virtually all unmarked RTP traffic (M=0 => byte1 ==
        // PT, PT in 0..=127), so it must stay outside the RTCP band despite
        // RFC 5761 §4 naming it as a last-resort RTCP allocation range.
        assert!(!is_rtcp_packet_type(1));
        assert!(!is_rtcp_packet_type(96));
        assert!(!is_rtcp_packet_type(191));
    }

    // -----------------------------------------------------------------------
    // RFC 3711 Appendix B.3 outbound SRTP (item 1). Mirrors
    // `tests/it/srtp_rfc3711_vectors.rs`'s
    // `srtp_context_reproduces_appendix_b3_ciphertext` (the existing
    // decrypt-direction fixture test), but exercises `MediaTransport`'s own
    // new `encrypt_rtp`/`encrypt_rtcp` — not just the underlying
    // `rtc_srtp::context::Context` the fixture test already covers
    // directly.
    // -----------------------------------------------------------------------

    /// RFC 3711 Appendix B.3 master key/salt — same values as
    /// `tests/it/srtp_rfc3711_vectors.rs`'s `B3_MASTER_KEY`/`B3_MASTER_SALT`.
    const APPENDIX_B3_MASTER_KEY: [u8; 16] = [
        0xE1, 0xF9, 0x7A, 0x0D, 0x3E, 0x01, 0x8B, 0xE0, 0xD6, 0x4F, 0xA3, 0x2C, 0x06, 0xDE, 0x41,
        0x39,
    ];
    const APPENDIX_B3_MASTER_SALT: [u8; 14] = [
        0x0E, 0xC6, 0x75, 0xAD, 0x49, 0x8A, 0xFE, 0xEB, 0xB6, 0x96, 0x0B, 0x3A, 0xAB, 0xE6,
    ];

    /// Builds a `MediaTransport` via the real constructor, then seeds
    /// `srtp_write` directly with the Appendix B.3 vectors — same-module
    /// test access to the private field stands in for a completed DTLS
    /// handshake, which `select_read_write_material`'s own test above
    /// already covers independently.
    fn transport_with_appendix_b3_write_context() -> MediaTransport {
        let mut mt =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        mt.srtp_write = Some(
            SrtpContext::new(
                &APPENDIX_B3_MASTER_KEY,
                &APPENDIX_B3_MASTER_SALT,
                ProtectionProfile::Aes128CmHmacSha1_80,
                None,
                None,
                test_crypto().crypto(),
            )
            .unwrap(),
        );
        mt
    }

    #[test]
    fn encrypt_rtp_reproduces_appendix_b3_ciphertext() {
        let mut mt = transport_with_appendix_b3_write_context();
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(0),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(0),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0xAAu8; 32],
        };

        let protected = mt.encrypt_rtp(&packet).expect("encrypt_rtp");

        // Independent oracle: a freshly-built `rtc_srtp::context::Context`
        // keyed identically, not the same object `encrypt_rtp` used
        // internally — proves `MediaTransport::encrypt_rtp` (typed-packet
        // serialization + delegation) reproduces the same Appendix B.3
        // ciphertext, not just that the library agrees with itself.
        let mut oracle_ctx = SrtpContext::new(
            &APPENDIX_B3_MASTER_KEY,
            &APPENDIX_B3_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap();
        let expected = oracle_ctx
            .encrypt_rtp(&packet.try_to_bytes().unwrap())
            .unwrap();
        assert_eq!(protected, expected.to_vec());

        // And it must decrypt back to the original plaintext.
        let mut dec_ctx = SrtpContext::new(
            &APPENDIX_B3_MASTER_KEY,
            &APPENDIX_B3_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap();
        assert_eq!(
            dec_ctx.decrypt_rtp(&protected).unwrap().to_vec(),
            packet.try_to_bytes().unwrap()
        );
    }

    /// T15: an over-range hand-built packet (16 CSRCs; the CC field is 4
    /// bits) and a compound packet with no leading report must return `Err`,
    /// not panic inside `to_bytes`.
    #[test]
    fn encrypt_rtp_and_rtcp_reject_unserializable_packets_without_panicking() {
        let mut mt = transport_with_appendix_b3_write_context();
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(0),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(0),
            csrc: vec![0u32; 16],
            extension: None,
            padding: None,
            payload: &[0xAAu8; 8],
        };
        assert!(matches!(
            mt.encrypt_rtp(&packet),
            Err(Error::Media(MediaError::Other(_)))
        ));
        let empty = rtp_packet::rtcp::CompoundPacket {
            packets: Vec::new(),
        };
        assert!(matches!(
            mt.encrypt_rtcp(&empty),
            Err(Error::Media(MediaError::Other(_)))
        ));
    }

    #[test]
    fn encrypt_rtcp_reproduces_appendix_b3_behaviour() {
        let mut mt = transport_with_appendix_b3_write_context();
        let compound = rtp_packet::rtcp::CompoundPacket::new(vec![
            rtp_packet::rtcp::RtcpPacket::SenderReport(rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(0),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            )),
        ])
        .unwrap();

        let protected = mt.encrypt_rtcp(&compound).expect("encrypt_rtcp");

        let mut dec_ctx = SrtpContext::new(
            &APPENDIX_B3_MASTER_KEY,
            &APPENDIX_B3_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap();
        assert_eq!(
            dec_ctx.decrypt_rtcp(&protected).unwrap().to_vec(),
            compound.try_to_bytes().unwrap()
        );
    }

    #[test]
    fn encrypt_rtp_before_handshake_errors() {
        let mut mt =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(0),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(0),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0u8; 4],
        };
        match mt.encrypt_rtp(&packet) {
            Err(Error::Media(MediaError::Other(_))) => {}
            Err(other) => panic!("expected Error::Media, got {other:?}"),
            Ok(_) => panic!("expected an error: no srtp write context before handshake"),
        }
    }

    // -----------------------------------------------------------------------
    // Key lifetime / rekey (issue #948 item 3): RFC 3711 §8.2/§9.2's
    // `maximum_lifetime` trigger and RFC 5764 §5.2's key-retention rekey
    // path.
    // -----------------------------------------------------------------------

    /// A second master key/salt, distinct from [`APPENDIX_B3_MASTER_KEY`]/
    /// [`APPENDIX_B3_MASTER_SALT`], standing in for the fresh key set a
    /// completed rehandshake would install — used to prove the *retired*
    /// (old) context, not the current one, is what recovers a
    /// reordered/old-keyed packet.
    const OTHER_MASTER_KEY: [u8; 16] = [0xFF; 16];
    const OTHER_MASTER_SALT: [u8; 14] = [0xFF; 14];

    fn b3_srtp_context() -> SrtpContext {
        SrtpContext::new(
            &APPENDIX_B3_MASTER_KEY,
            &APPENDIX_B3_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap()
    }

    fn other_srtp_context() -> SrtpContext {
        SrtpContext::new(
            &OTHER_MASTER_KEY,
            &OTHER_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap()
    }

    /// Builds a `MediaTransport` via the real constructor, then seeds
    /// `dtls_peer` + both SRTP contexts directly — same-module test access
    /// standing in for a completed handshake, exactly as
    /// `transport_with_appendix_b3_write_context` already does for the
    /// write-only tests above.
    fn transport_with_completed_handshake(setup: SetupRole) -> (MediaTransport, SocketAddr) {
        let mut mt = MediaTransport::new(test_config(setup), test_now(), test_bounds()).unwrap();
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        mt.dtls_peer = Some(peer);
        mt.selected_pair_addr = Some(peer);
        mt.srtp_read = Some(b3_srtp_context());
        mt.srtp_write = Some(b3_srtp_context());
        (mt, peer)
    }

    fn rtp_test_packet(sequence_number: u16) -> rtp_packet::RtpPacket<'static> {
        rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(sequence_number),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(0),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0xAA; 32],
        }
    }

    #[test]
    fn exceeds_maximum_lifetime_boundary() {
        // Bite test: change `count >= MAXIMUM_LIFETIME_PACKETS` to `>` and
        // the middle assertion flips to failing.
        assert!(!exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS - 1));
        assert!(exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS));
        assert!(exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS + 1));
    }

    #[test]
    fn needs_rekey_reports_threshold_crossing_on_every_counter() {
        let mut mt =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        assert!(!mt.needs_rekey());

        mt.write_rtp_count = MAXIMUM_LIFETIME_PACKETS - 1;
        assert!(!mt.needs_rekey(), "one below the limit must not trigger");
        mt.write_rtp_count = MAXIMUM_LIFETIME_PACKETS;
        assert!(
            mt.needs_rekey(),
            "write_rtp_count at the limit must trigger"
        );
        mt.write_rtp_count = 0;

        mt.write_rtcp_count = MAXIMUM_LIFETIME_PACKETS;
        assert!(
            mt.needs_rekey(),
            "write_rtcp_count at the limit must trigger"
        );
        mt.write_rtcp_count = 0;

        mt.read_rtp_count = MAXIMUM_LIFETIME_PACKETS;
        assert!(mt.needs_rekey(), "read_rtp_count at the limit must trigger");
        mt.read_rtp_count = 0;

        mt.read_rtcp_count = MAXIMUM_LIFETIME_PACKETS;
        assert!(
            mt.needs_rekey(),
            "read_rtcp_count at the limit must trigger"
        );
    }

    #[test]
    fn encrypt_rtp_and_rtcp_increment_write_counters() {
        let mut mt = transport_with_appendix_b3_write_context();
        assert_eq!(mt.write_rtp_count, 0);
        assert_eq!(mt.write_rtcp_count, 0);

        mt.encrypt_rtp(&rtp_test_packet(0)).expect("encrypt_rtp");
        assert_eq!(mt.write_rtp_count, 1);
        mt.encrypt_rtp(&rtp_test_packet(1)).expect("encrypt_rtp");
        assert_eq!(mt.write_rtp_count, 2);
        assert_eq!(
            mt.write_rtcp_count, 0,
            "RTP encryption must not touch the RTCP counter"
        );

        let compound = rtp_packet::rtcp::CompoundPacket::new(vec![
            rtp_packet::rtcp::RtcpPacket::SenderReport(rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(0),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            )),
        ])
        .unwrap();
        mt.encrypt_rtcp(&compound).expect("encrypt_rtcp");
        assert_eq!(mt.write_rtcp_count, 1);
        assert_eq!(
            mt.write_rtp_count, 2,
            "RTCP encryption must not touch the RTP counter"
        );
    }

    #[test]
    fn handle_datagram_increments_read_counter_on_successful_decrypt() {
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        let mut oracle = b3_srtp_context();
        let ciphertext = oracle
            .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
            .unwrap()
            .to_vec();

        assert_eq!(mt.read_rtp_count, 0);
        let now = test_now();
        let events = mt
            .handle_datagram(peer, &ciphertext, now)
            .expect("handle_datagram");
        assert_eq!(
            events.len(),
            1,
            "must decrypt to exactly one MediaEvent::Rtp"
        );
        assert_eq!(mt.read_rtp_count, 1);
    }

    // Regression (audit run-09 W20): the RFC 3550 §5.3.1 header extension
    // (RFC 8285 CVO/AV1-dependency-descriptor/`mid`/`rid` and similar all
    // ride on it) must survive decrypt into `DecryptedRtp`, not be dropped.
    #[test]
    fn decrypted_rtp_preserves_the_header_extension() {
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        let mut oracle = b3_srtp_context();
        let mut pkt = rtp_test_packet(0);
        pkt.extension = Some(rtp_packet::HeaderExtension {
            profile_id: 0xBEDE,
            data: &[0xDE, 0xAD, 0xBE, 0xEF],
        });
        let ciphertext = oracle
            .encrypt_rtp(&pkt.try_to_bytes().unwrap())
            .unwrap()
            .to_vec();

        let events = mt
            .handle_datagram(peer, &ciphertext, test_now())
            .expect("handle_datagram");
        match &events[..] {
            [MediaEvent::Rtp(rtp)] => {
                let ext = rtp
                    .extension
                    .as_ref()
                    .expect("extension must not be dropped");
                assert_eq!(ext.profile_id, 0xBEDE);
                assert_eq!(ext.data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
            }
            other => panic!("expected exactly one MediaEvent::Rtp, got {other:?}"),
        }
    }

    /// r14-RTCP-C1 (#1071): a browser WHEP viewer's SRTCP is mostly RFC 4585
    /// feedback (here a bare PSFB PLI, RFC 4585 §6.3.1, PT=206 FMT=1, sent
    /// alone as Reduced-Size RTCP per RFC 5506 §4.1) — `rtp_packet::rtcp` now
    /// decodes it as `RtcpPacket::Unknown` inside `MediaEvent::Rtcp`, not
    /// `RtcpUnsupported`, since `CompoundPacket` no longer requires an
    /// unrecognized leading PT to be SR/RR. Still surfaces as an event, not
    /// the `Err` a forged/stray datagram gets (which multimux's WHEP silence
    /// timer relies on to tell a live viewer from noise).
    #[test]
    fn authenticated_bare_feedback_srtcp_decodes_as_rtcp_unknown_forged_is_an_error() {
        const PLI: [u8; 12] = [
            0x81, 0xCE, 0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        ];
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);

        // SRTCP under the wrong key must still fail authentication — but as
        // an `AuthFailure` event, not `Err` (audit run-09 W20): anyone can
        // send a byte in the SRTP/SRTCP band, so this is the expected
        // outcome for spoofed traffic, not a transport error.
        let mut forger = other_srtp_context();
        let forged = forger.encrypt_rtcp(&PLI).unwrap().to_vec();
        let events = mt
            .handle_datagram(peer, &forged, test_now())
            .expect("an authentication failure is an event, not Err");
        assert!(
            matches!(&events[..], [MediaEvent::AuthFailure { is_rtcp: true, .. }]),
            "expected exactly one AuthFailure(is_rtcp: true), got {events:?}"
        );

        let mut oracle = b3_srtp_context();
        let genuine = oracle.encrypt_rtcp(&PLI).unwrap().to_vec();
        let events = mt
            .handle_datagram(peer, &genuine, test_now())
            .expect("an authenticated feedback packet is not an error");
        match &events[..] {
            [MediaEvent::Rtcp(compound)] => {
                assert_eq!(compound.packets.len(), 1);
                match &compound.packets[0] {
                    rtp_packet::rtcp::RtcpPacket::Unknown {
                        packet_type,
                        payload,
                        ..
                    } => {
                        assert_eq!(*packet_type, 206);
                        assert_eq!(payload, &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
                    }
                    other => panic!("expected RtcpPacket::Unknown, got {other:?}"),
                }
            }
            other => panic!("expected exactly one MediaEvent::Rtcp, got {other:?}"),
        }
        assert_eq!(mt.read_rtcp_count, 1);
    }

    /// r14-RTCP-C1 (#1071): before the fix, a compound packet carrying a real
    /// SR immediately followed by RFC 4585 PSFB feedback failed
    /// `CompoundPacket::parse` on the unrecognized PT and surfaced as
    /// `RtcpUnsupported`, discarding the parsed SR along with it — the caller
    /// never saw the sender's own stats, only proof of life. After the fix,
    /// the SR is delivered intact and the PSFB packet decodes as
    /// `RtcpPacket::Unknown`, both inside one `MediaEvent::Rtcp`.
    #[test]
    fn compound_sr_then_unrecognized_feedback_still_delivers_the_sr() {
        #[rustfmt::skip]
        const SR_THEN_PLI: [u8; 40] = [
            0x80, 0xC8, 0x00, 0x06, // SR header: V=2, RC=0, PT=200, length=6
            0x11, 0x22, 0x33, 0x44, // SSRC
            0x00, 0x00, 0x00, 0x00, // NTP MSW
            0x00, 0x00, 0x00, 0x00, // NTP LSW
            0x00, 0x00, 0x00, 0x00, // RTP timestamp
            0x00, 0x00, 0x00, 0x00, // packet_count
            0x00, 0x00, 0x00, 0x00, // octet_count
            // PSFB PLI (RFC 4585 §6.3.1, PT=206 FMT=1) immediately follows.
            0x81, 0xCE, 0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        ];
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        let mut oracle = b3_srtp_context();
        let genuine = oracle.encrypt_rtcp(&SR_THEN_PLI).unwrap().to_vec();

        let events = mt
            .handle_datagram(peer, &genuine, test_now())
            .expect("SR + unrecognized feedback must decrypt");
        let compound = match &events[..] {
            [MediaEvent::Rtcp(cp)] => cp,
            other => panic!("expected exactly one MediaEvent::Rtcp, got {other:?}"),
        };
        assert_eq!(compound.packets.len(), 2);
        match &compound.packets[0] {
            rtp_packet::rtcp::RtcpPacket::SenderReport(sr) => {
                assert_eq!(sr.ssrc.get(), 0x1122_3344)
            }
            other => panic!("expected the SR to survive, got {other:?}"),
        }
        match &compound.packets[1] {
            rtp_packet::rtcp::RtcpPacket::Unknown { packet_type, .. } => {
                assert_eq!(*packet_type, 206);
            }
            other => panic!("expected the PSFB as Unknown, got {other:?}"),
        }
    }

    /// `RtcpUnsupported` still exists for SRTCP that authenticates but is not
    /// a *valid ordering* of RTCP packets — a lone SDES (a recognized RFC
    /// 3550 §6 type, not SR/RR, and not `RtcpPacket::Unknown`) leading with no
    /// preceding report — distinct from the now-decodable bare-feedback case
    /// above. (A bad version field can't reach this path at all: the SRTP
    /// layer itself validates the RTCP version before it will encrypt.)
    #[test]
    fn authenticated_but_genuinely_malformed_srtcp_is_rtcp_unsupported() {
        // Lone SDES, SC=1, one empty chunk (SSRC + terminator + padding):
        // V=2, PT=202, length=2 -> total_len=12 bytes (the SRTP layer
        // requires a minimum RTCP length, so an empty SC=0 packet is too
        // short to even reach the crypto layer, let alone this crate).
        #[rustfmt::skip]
        const LONE_SDES: [u8; 12] = [
            0x81, 0xCA, 0x00, 0x02, // header: V=2, SC=1, PT=202, length=2
            0x11, 0x22, 0x33, 0x44, // chunk SSRC
            0x00, 0x00, 0x00, 0x00, // item-list terminator + padding
        ];
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        let mut oracle = b3_srtp_context();
        let genuine = oracle.encrypt_rtcp(&LONE_SDES).unwrap().to_vec();

        let events = mt
            .handle_datagram(peer, &genuine, test_now())
            .expect("an authenticated-but-malformed packet is not an error");
        assert!(
            matches!(&events[..], [MediaEvent::RtcpUnsupported(_)]),
            "expected exactly one RtcpUnsupported, got {events:?}"
        );
        assert_eq!(mt.read_rtcp_count, 1);
    }

    #[test]
    fn rekey_before_any_handshake_errors() {
        let mut mt =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        match mt.rekey(test_now()) {
            Err(Error::Media(MediaError::Other(_))) => {}
            Err(other) => panic!("expected Error::Media, got {other:?}"),
            Ok(()) => panic!("expected an error: no dtls handshake has ever completed"),
        }
    }

    #[test]
    fn rekey_on_passive_errors_without_tearing_down_the_association() {
        // Regression (audit run-09 W19): `rekey()` on `SetupRole::Passive`
        // must not tear down the working association. `maybe_start_active_dtls`
        // is a no-op for Passive — it only ever dials out for Active — so
        // doing the teardown anyway would leave the Passive side waiting
        // forever for a `ClientHello` a browser/OBS peer never sends without
        // a new SDP offer, silently ending media for good.
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        mt.write_rtp_count = 5;
        mt.read_rtp_count = 7;

        match mt.rekey(test_now()) {
            Err(Error::Media(MediaError::Other(_))) => {}
            Err(other) => panic!("expected Error::Media, got {other:?}"),
            Ok(()) => panic!("expected Passive rekey to be refused"),
        }

        // Nothing was torn down: the existing keys and counters are intact,
        // and the still-working association keeps decrypting.
        assert!(mt.srtp_write.is_some(), "write context must not be dropped");
        assert!(
            mt.srtp_read.is_some(),
            "read context must not be moved to retired"
        );
        assert!(mt.retired_srtp_read.is_none());
        assert_eq!(mt.write_rtp_count, 5);
        assert_eq!(mt.read_rtp_count, 7);

        let mut oracle = b3_srtp_context();
        let packet = oracle
            .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
            .unwrap()
            .to_vec();
        let events = mt
            .handle_datagram(peer, &packet, test_now())
            .expect("the untouched association keeps decrypting after a refused rekey");
        assert_eq!(events.len(), 1, "expected the RTP packet to still decrypt");
    }

    #[test]
    fn rekey_retires_read_context_and_drops_write_context() {
        // Active, not Passive: Passive's rekey is refused outright (see
        // `rekey_on_passive_errors_without_tearing_down_the_association`
        // above) rather than tearing anything down, so this teardown
        // behaviour is exercised on the role that actually redials.
        let (mut mt, _peer) = transport_with_completed_handshake(SetupRole::Active);
        mt.write_rtp_count = 5;
        mt.read_rtp_count = 7;

        mt.rekey(test_now()).expect("rekey");

        assert!(
            mt.srtp_write.is_none(),
            "RFC 3711 §9.2: the write key MUST NOT be reused past rekey"
        );
        assert!(
            mt.srtp_read.is_none(),
            "the read context moves to the retired slot, it is not left in place"
        );
        assert!(
            mt.retired_srtp_read.is_some(),
            "RFC 5764 §5.2: the old read key must be retained, not dropped outright"
        );
        assert_eq!(mt.write_rtp_count, 0);
        assert_eq!(mt.read_rtp_count, 0);
    }

    /// The central bite test for issue #948 item 3, in two parts. Comment
    /// out the `self.retired_srtp_read = Some(...)` line in `rekey` (i.e.
    /// disable the RFC 5764 §5.2 retention this test exists to check), and
    /// part 1 fails: with no current *and* no retired read context, the
    /// reordered packet is silently dropped (0 events) instead of
    /// decrypted.
    #[test]
    fn retired_read_context_decrypts_reordered_packet_until_msl_elapses_then_stops() {
        // Active, not Passive: Passive's rekey is refused outright (see
        // `rekey_on_passive_errors_without_tearing_down_the_association`),
        // so the "no current read context yet" case is exercised on the
        // role that actually redials — `rekey` itself only ever starts a
        // new handshake, it doesn't complete one synchronously, so
        // `srtp_read` is `None` here too until a later handshake completes.
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Active);
        let mut oracle = b3_srtp_context();
        // The "in-flight when the rekey happened" packet: encrypted under
        // the about-to-be-retired key, arrives only after `rekey` below.
        let reordered_packet = oracle
            .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
            .unwrap()
            .to_vec();

        let t0 = test_now();
        mt.rekey(t0).expect("rekey");
        // `rekey` only starts the new handshake (redials); it never
        // completes synchronously, so `srtp_read` stays `None` until a
        // later `handle_datagram` finishes it (never, in this test) —
        // decrypting the reordered packet now depends entirely on
        // `retired_srtp_read`.
        assert!(mt.srtp_read.is_none());

        // Part 1: within the retention window, the retired key recovers it.
        let events = mt
            .handle_datagram(peer, &reordered_packet, t0)
            .expect("handle_datagram within retention window");
        assert_eq!(events.len(), 1, "the reordered packet must still decrypt");
        match &events[0] {
            MediaEvent::Rtp(rtp) => assert_eq!(rtp.sequence_number, 0),
            other => panic!("expected MediaEvent::Rtp, got {other:?}"),
        }

        // Part 2: once RETIRED_KEY_RETENTION has elapsed, the key is
        // purged (via `on_deadline`) and the same key material can no
        // longer decrypt anything — a *different* reordered packet (a
        // fresh sequence number, so this isn't a replay-window rejection
        // masquerading as "no key") is now dropped silently, same as the
        // pre-handshake case.
        let t1 = t0
            .checked_add(RETIRED_KEY_RETENTION + Duration::from_secs(1))
            .expect("a representable test deadline");
        mt.on_deadline(t1);
        assert!(
            mt.retired_srtp_read.is_none(),
            "the retired key must be purged after MSL"
        );

        let another_reordered_packet = oracle
            .encrypt_rtp(&rtp_test_packet(1).try_to_bytes().unwrap())
            .unwrap()
            .to_vec();
        let events_after_expiry = mt
            .handle_datagram(peer, &another_reordered_packet, t1)
            .expect("handle_datagram after retention expiry");
        assert!(
            events_after_expiry.is_empty(),
            "past the MSL, there is no key left to decrypt with"
        );
    }

    /// The RFC 5764 §5.2 scenario in its most literal form: a packet
    /// reordered across the rekey boundary arrives *after* a new
    /// handshake has already installed fresh keys, so it fails
    /// authentication under the current context — and only then should
    /// the retired context be tried. Bite test: skip straight to `Err`
    /// on a current-context failure (i.e. never fall back to
    /// `retired_srtp_read`), and this fails — `handle_datagram` would
    /// return `Err` instead of the one decrypted `MediaEvent::Rtp`.
    #[test]
    fn retired_read_context_recovers_packet_that_fails_the_new_key() {
        let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
        // Simulate "a rekey already happened, and a new handshake already
        // completed": `srtp_read` is the *new* key, `retired_srtp_read` is
        // the *old* one, both present at once — the exact window RFC 5764
        // §5.2 describes.
        mt.srtp_read = Some(other_srtp_context());
        mt.retired_srtp_read = Some((
            b3_srtp_context(),
            mt.now_at(test_now()) + RETIRED_KEY_RETENTION,
        ));

        let mut oracle = b3_srtp_context();
        let old_keyed_packet = oracle
            .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
            .unwrap()
            .to_vec();

        let events = mt
            .handle_datagram(peer, &old_keyed_packet, test_now())
            .expect("must recover via the retired context, not error out");
        assert_eq!(events.len(), 1);
        match &events[0] {
            MediaEvent::Rtp(rtp) => assert_eq!(rtp.sequence_number, 0),
            other => panic!("expected MediaEvent::Rtp, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------
    // DTLS peer-certificate fingerprint verification (RFC 8122 §5, RFC 5764
    // §5). These two run the real handshake between two `MediaTransport`s in
    // process. They live here rather than in `tests/it/dtls_fingerprint.rs`
    // because a certificate is generated inside `MediaTransport::new`, so
    // through the public API alone side A can only learn B's fingerprint by
    // constructing B — and vice versa, one of them necessarily holds a stale
    // value; these tests pre-generate both certificates and build through
    // the private `with_certificate`. Everything observable from outside
    // (wrong-fingerprint rejection, malformed fingerprints at `new`, the
    // address gate) is covered there.
    // -----------------------------------------------------------------------

    fn reserve_loopback_addr() -> SocketAddr {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        drop(socket);
        addr
    }

    struct LoopbackPair {
        a: MediaTransport,
        b: MediaTransport,
        a_addr: SocketAddr,
        b_addr: SocketAddr,
    }

    /// Two transports wired together in-process with each other's genuine
    /// fingerprint: A is the DTLS client + ICE controlling agent, B the
    /// server + controlled — the same role split as a WHIP publisher facing
    /// this crate's passive ingest side. Both certificates are pre-generated
    /// so each side can be constructed already holding the other's real
    /// digest (the verify closure captures it at construction time).
    fn loopback_pair() -> LoopbackPair {
        loopback_pair_with_max_remote(MAX_REMOTE_CANDIDATES)
    }

    /// Same as [`loopback_pair`], but with both sides'
    /// [`MediaTransportBounds::max_remote_candidates`] set to `cap` instead
    /// of the default — for tests that need to exhaust a small cap (e.g.
    /// the STUN-source-address one below).
    /// Build one transport through the private certificate constructor, so a
    /// test can pair two sides that already hold each other's genuine
    /// fingerprint (impossible through `new`, which generates the
    /// certificate internally).
    fn transport_with_certificate(
        config: MediaTransportConfig,
        certificate: Certificate,
        cap: usize,
    ) -> MediaTransport {
        let digest = parse_fingerprint_value(&config.remote_fingerprint).unwrap();
        MediaTransport::with_certificate(
            config,
            digest,
            certificate,
            test_crypto(),
            test_now(),
            MediaTransportBounds {
                max_remote_candidates: cap,
                timer_floor: core::time::Duration::from_millis(1),
                ..test_bounds()
            },
        )
        .unwrap()
    }

    #[test]
    fn peer_flight_with_p224_certificate_is_refused_by_curve_name() {
        let local = reserve_loopback_addr();
        let peer = reserve_loopback_addr();
        let cert = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let mut transport = transport_with_certificate(
            MediaTransportConfig {
                local_addr: local,
                local_ice_ufrag: "p224a0ufrag".into(),
                local_ice_pwd: "p224a-ice-password-0000000".into(),
                remote_ice_ufrag: "p224b0ufrag".into(),
                remote_ice_pwd: "p224b-ice-password-0000000".into(),
                is_controlling: false,
                local_setup: SetupRole::Active,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {}", "00:".repeat(31) + "00"),
            },
            cert,
            MAX_REMOTE_CANDIDATES,
        );
        transport.selected_pair_addr = Some(peer);
        let flight = super::super::peer_cert::certificate_flight(&test_fixtures::read(
            "webrtc/p224-self-signed.der",
        ));
        let err = transport
            .handle_datagram(peer, &flight, test_now())
            .unwrap_err();
        assert_eq!(
            err,
            Error::Media(MediaError::UnsupportedCertificateCurve {
                curve: "secp224r1".to_string()
            })
        );
    }

    fn loopback_pair_with_max_remote(cap: usize) -> LoopbackPair {
        let a_addr = reserve_loopback_addr();
        let b_addr = reserve_loopback_addr();
        let cert_a = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let cert_b = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let fp_a = sha256_fingerprint(cert_a.certificate[0].as_ref());
        let fp_b = sha256_fingerprint(cert_b.certificate[0].as_ref());
        let mut a = transport_with_certificate(
            MediaTransportConfig {
                local_addr: a_addr,
                local_ice_ufrag: "loopa0ufrag".into(),
                local_ice_pwd: "loopa-ice-password-0000000".into(),
                remote_ice_ufrag: "loopb0ufrag".into(),
                remote_ice_pwd: "loopb-ice-password-0000000".into(),
                is_controlling: true,
                local_setup: SetupRole::Active,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {fp_b}"),
            },
            cert_a,
            cap,
        );
        let mut b = transport_with_certificate(
            MediaTransportConfig {
                local_addr: b_addr,
                local_ice_ufrag: "loopb0ufrag".into(),
                local_ice_pwd: "loopb-ice-password-0000000".into(),
                remote_ice_ufrag: "loopa0ufrag".into(),
                remote_ice_pwd: "loopa-ice-password-0000000".into(),
                is_controlling: false,
                local_setup: SetupRole::Passive,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {fp_a}"),
            },
            cert_b,
            cap,
        );
        a.add_remote_candidate(&b.local_candidates()[0]).unwrap();
        b.add_remote_candidate(&a.local_candidates()[0]).unwrap();
        LoopbackPair {
            a,
            b,
            a_addr,
            b_addr,
        }
    }

    /// Pump datagrams between the pair until both report
    /// `DtlsHandshakeComplete` (panicking after `budget` of VIRTUAL time),
    /// recording every DTLS-band datagram A sent — its first is the
    /// ClientHello, reused by the address-gate test.
    ///
    /// No sleeping: when a round makes no progress the virtual clock jumps to
    /// the earlier of the two transports' `next_deadline` deadlines and runs
    /// `on_deadline` there.
    fn pump_until_both_complete(pair: &mut LoopbackPair, budget: Duration) -> Vec<Vec<u8>> {
        let t0 = test_now();
        let mut now = t0;
        let mut a_dtls_datagrams = Vec::new();
        let (mut a_done, mut b_done) = (false, false);
        while now.saturating_duration_since(t0) <= budget && !(a_done && b_done) {
            let mut progressed = false;
            while let Some(dgram) = pair.a.poll_transmit() {
                if dgram.bytes.first().is_some_and(|&b| (20..=63).contains(&b)) {
                    a_dtls_datagrams.push(dgram.bytes.clone());
                }
                for event in pair
                    .b
                    .handle_datagram(pair.a_addr, &dgram.bytes, now)
                    .expect("B feed")
                {
                    if matches!(event, MediaEvent::DtlsHandshakeComplete) {
                        b_done = true;
                    }
                }
                progressed = true;
            }
            while let Some(dgram) = pair.b.poll_transmit() {
                for event in pair
                    .a
                    .handle_datagram(pair.b_addr, &dgram.bytes, now)
                    .expect("A feed")
                {
                    if matches!(event, MediaEvent::DtlsHandshakeComplete) {
                        a_done = true;
                    }
                }
                progressed = true;
            }
            let both_done = a_done && b_done;
            if !progressed && !both_done {
                // Nothing in flight: jump the virtual clock to whichever
                // transport is due next (at least 1 ms ahead, so the loop
                // always advances).
                let (Some(a_next), Some(b_next)) = (pair.a.next_deadline(), pair.b.next_deadline())
                else {
                    break;
                };
                let next = a_next.min(b_next);
                now = pair
                    .a
                    .stamp_of(next)
                    .checked_add(Duration::from_millis(1))
                    .map_or_else(|| pair.a.stamp_of(next), |plus| plus.max(now));
                pair.a.on_deadline(now);
                pair.b.on_deadline(now);
            }
        }
        assert!(
            a_done && b_done,
            "two MediaTransports holding each other's real fingerprint must complete the DTLS handshake"
        );
        a_dtls_datagrams
    }

    #[test]
    fn peer_close_notify_ends_the_session_cleanly() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));

        let now = test_now();
        pair.a.close(now);
        let mut b_events = Vec::new();
        let mut a_events = Vec::new();
        for _ in 0..8 {
            while let Some(d) = pair.a.poll_transmit() {
                b_events.extend(
                    pair.b
                        .handle_datagram(pair.a_addr, &d.bytes, now)
                        .expect("a peer's close_notify is not an error"),
                );
            }
            while let Some(d) = pair.b.poll_transmit() {
                if let Ok(events) = pair.a.handle_datagram(pair.b_addr, &d.bytes, now) {
                    a_events.extend(events);
                }
            }
        }
        assert!(
            b_events.iter().any(|e| matches!(e, MediaEvent::DtlsClosed)),
            "B must report DtlsClosed: {b_events:?}"
        );
        assert!(matches!(
            pair.b.encrypt_rtp(&rtp_test_packet(1)),
            Err(Error::Media(MediaError::Other(_)))
        ));
        assert!(matches!(
            pair.a.encrypt_rtp(&rtp_test_packet(1)),
            Err(Error::Media(MediaError::Other(_)))
        ));
        assert!(
            !a_events
                .iter()
                .any(|e| matches!(e, MediaEvent::Rtp(_) | MediaEvent::DtlsHandshakeComplete)),
            "{a_events:?}"
        );
    }

    #[test]
    fn a_spoofed_unsupported_curve_flight_after_the_handshake_leaves_the_session_up() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));

        let flight = super::super::peer_cert::certificate_flight(&test_fixtures::read(
            "webrtc/p224-self-signed.der",
        ));
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &flight, test_now())
            .expect("a plaintext flight after the handshake is ignored, not a teardown");
        assert!(events.is_empty(), "{events:?}");

        let protected = pair.a.encrypt_rtp(&rtp_test_packet(9)).unwrap();
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 9),
            "media must still flow after the spoofed flight: {events:?}"
        );
    }

    #[test]
    fn dtls_accepts_matching_fingerprint() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));

        // The happy path still works end to end: media flows in both
        // directions under the keys the completed handshake installed.
        let protected = pair.a.encrypt_rtp(&rtp_test_packet(7)).unwrap();
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 7),
            "B must decrypt A's RTP: {events:?}"
        );

        let protected = pair.b.encrypt_rtp(&rtp_test_packet(8)).unwrap();
        let events = pair
            .a
            .handle_datagram(pair.b_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 8),
            "A must decrypt B's RTP: {events:?}"
        );
    }

    fn bye_compound(ssrc: u32) -> rtp_packet::rtcp::CompoundPacket {
        rtp_packet::rtcp::CompoundPacket::new(vec![
            rtp_packet::rtcp::RtcpPacket::SenderReport(rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(ssrc),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            )),
            rtp_packet::rtcp::RtcpPacket::Bye(rtp_packet::rtcp::Bye {
                sources: vec![ssrc],
                reason: None,
                padding: None,
            }),
        ])
        .unwrap()
    }

    #[test]
    fn a_replay_window_below_the_rfc_3711_minimum_is_refused() {
        for window in [0, MIN_REPLAY_WINDOW - 1] {
            let result = MediaTransport::new(
                test_config(SetupRole::Passive),
                test_now(),
                MediaTransportBounds {
                    replay_window: window,
                    ..test_bounds()
                },
            );
            assert!(
                matches!(
                    result,
                    Err(Error::Media(MediaError::InvalidBounds {
                        field: "replay_window",
                        ..
                    }))
                ),
                "window {window}"
            );
        }
        assert!(
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).is_ok()
        );
    }

    #[test]
    fn a_replayed_srtp_packet_is_rejected_and_reported() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let protected = pair.a.encrypt_rtp(&rtp_test_packet(5)).unwrap();
        let first = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(matches!(&first[..], [MediaEvent::Rtp(r)] if r.sequence_number == 5));
        let second = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(
                &second[..],
                [MediaEvent::AuthFailure { is_rtcp: false, .. }]
            ),
            "a replay must be rejected and reported: {second:?}"
        );
    }

    #[test]
    fn a_replayed_srtcp_bye_is_rejected_and_reported() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let protected = pair.a.encrypt_rtcp(&bye_compound(7)).unwrap();
        let first = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(matches!(&first[..], [MediaEvent::Rtcp(_)]), "{first:?}");
        let second = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&second[..], [MediaEvent::AuthFailure { is_rtcp: true, .. }]),
            "a replayed BYE must be rejected and reported: {second:?}"
        );
    }

    #[test]
    fn srtp_reordered_within_the_window_is_accepted() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let packets: Vec<Vec<u8>> = (10..20)
            .map(|n| pair.a.encrypt_rtp(&rtp_test_packet(n)).unwrap())
            .collect();
        for index in [9, 0, 5, 3, 8, 1, 7, 2, 6, 4] {
            let events = pair
                .b
                .handle_datagram(pair.a_addr, &packets[index], test_now())
                .unwrap();
            assert!(
                matches!(&events[..], [MediaEvent::Rtp(_)]),
                "packet {index} reordered inside the window must be accepted: {events:?}"
            );
        }
    }

    #[test]
    fn media_from_an_unselected_address_is_dropped_and_reported() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let intruder: SocketAddr = "127.0.0.1:59998".parse().unwrap();
        let protected = pair.a.encrypt_rtp(&rtp_test_packet(5)).unwrap();
        let events = pair
            .b
            .handle_datagram(intruder, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::UnselectedSource { addr }] if *addr == intruder),
            "{events:?}"
        );
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 5),
            "the dropped copy must not have consumed the replay slot: {events:?}"
        );
    }

    /// ICE restart mid-session (RFC 8445 §9): both sides install new
    /// credentials, ICE re-nominates a pair under them, and the DTLS/SRTP
    /// session is untouched — no new handshake, the same keys keep decrypting
    /// in both directions, before, during and after the restart.
    #[test]
    fn ice_restart_renominates_a_pair_and_keeps_the_dtls_srtp_session() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let before = pair.a.encrypt_rtp(&rtp_test_packet(1)).unwrap();

        let t0 = test_now();
        let (a_u, a_p) = ("newa0ufrag", "newa-ice-password-0000000");
        let (b_u, b_p) = ("newb0ufrag", "newb-ice-password-0000000");
        pair.a.restart_ice(a_u, a_p, b_u, b_p, t0).unwrap();
        pair.b.restart_ice(b_u, b_p, a_u, a_p, t0).unwrap();
        assert_eq!(
            pair.a.remote_candidate_count, 0,
            "the remote budget restarts"
        );
        let (cand_a, cand_b) = (
            pair.a.local_candidates()[0].clone(),
            pair.b.local_candidates()[0].clone(),
        );
        pair.a.add_remote_candidate(&cand_b).unwrap();
        pair.b.add_remote_candidate(&cand_a).unwrap();

        // Pump on virtual time until each side reports ICE connected again.
        let mut now = t0;
        let (mut a_ice, mut b_ice) = (false, false);
        while now.saturating_duration_since(t0) <= Duration::from_secs(8) && !(a_ice && b_ice) {
            let mut progressed = false;
            while let Some(d) = pair.a.poll_transmit() {
                for e in pair.b.handle_datagram(pair.a_addr, &d.bytes, now).unwrap() {
                    assert!(
                        !matches!(e, MediaEvent::DtlsHandshakeComplete),
                        "no new handshake"
                    );
                    b_ice |= matches!(&e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected);
                }
                progressed = true;
            }
            while let Some(d) = pair.b.poll_transmit() {
                for e in pair.a.handle_datagram(pair.b_addr, &d.bytes, now).unwrap() {
                    assert!(
                        !matches!(e, MediaEvent::DtlsHandshakeComplete),
                        "no new handshake"
                    );
                    a_ice |= matches!(&e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected);
                }
                progressed = true;
            }
            if !(progressed || a_ice && b_ice) {
                let (Some(a_next), Some(b_next)) = (pair.a.next_deadline(), pair.b.next_deadline())
                else {
                    panic!("a pending timer while checking");
                };
                let next = pair
                    .a
                    .stamp_of(a_next.min(b_next))
                    .checked_add(Duration::from_millis(1))
                    .map_or(now, |plus| plus.max(now));
                now = next;
                a_ice |= pair
                    .a
                    .on_deadline(now)
                    .iter()
                    .any(|e| matches!(e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected));
                b_ice |= pair
                    .b
                    .on_deadline(now)
                    .iter()
                    .any(|e| matches!(e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected));
            }
        }
        assert!(
            a_ice && b_ice,
            "ICE must reconnect under the new credentials"
        );

        // The pre-restart ciphertext still decrypts (same SRTP session), and
        // fresh media flows both ways.
        let events = pair.b.handle_datagram(pair.a_addr, &before, now).unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 1),
            "{events:?}"
        );
        let p = pair.a.encrypt_rtp(&rtp_test_packet(2)).unwrap();
        let events = pair.b.handle_datagram(pair.a_addr, &p, now).unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 2),
            "{events:?}"
        );
        let p = pair.b.encrypt_rtp(&rtp_test_packet(3)).unwrap();
        let events = pair.a.handle_datagram(pair.b_addr, &p, now).unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 3),
            "{events:?}"
        );

        // Credentials too short for RFC 8445 §5.4 are refused, state intact.
        assert!(matches!(
            pair.a.restart_ice("x", "y", b_u, b_p, now),
            Err(Error::Media(MediaError::Other(_)))
        ));
        assert!(matches!(
            pair.a.restart_ice(a_u, a_p, "", b_p, now),
            Err(Error::Media(MediaError::Other(_)))
        ));
    }

    /// The selected pair moves to a new remote address (an ICE restart after a network change)
    /// while a DTLS association is live: the association continues at the new address with no
    /// second handshake, media flows both ways, and a later close_notify still reaches the peer.
    #[test]
    fn a_pair_change_to_a_new_address_continues_the_dtls_association() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let a_new: SocketAddr = "127.0.0.1:58001".parse().unwrap();
        let b_new: SocketAddr = "127.0.0.1:58002".parse().unwrap();
        let now = test_now();
        pair.a.on_pair_selected(pair.a.now_at(now), b_new).unwrap();
        pair.b.on_pair_selected(pair.b.now_at(now), a_new).unwrap();

        let mut flights = 0;
        let mut a_events = Vec::new();
        let mut b_events = Vec::new();
        for _ in 0..4 {
            while let Some(d) = pair.a.poll_transmit() {
                assert_eq!(d.peer, b_new, "A's datagrams follow the selected pair");
                flights += 1;
                b_events.extend(
                    pair.b
                        .handle_datagram(a_new, &d.bytes, now)
                        .expect("B must not error on the moved association"),
                );
            }
            while let Some(d) = pair.b.poll_transmit() {
                assert_eq!(d.peer, a_new, "B's datagrams follow the selected pair");
                flights += 1;
                a_events.extend(
                    pair.a
                        .handle_datagram(b_new, &d.bytes, now)
                        .expect("A must not error on the moved association"),
                );
            }
        }
        assert_eq!(flights, 0, "no second handshake is started");
        assert!(a_events.is_empty() && b_events.is_empty());

        let p = pair.a.encrypt_rtp(&rtp_test_packet(40)).unwrap();
        let events = pair.b.handle_datagram(a_new, &p, now).unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 40),
            "{events:?}"
        );
        let p = pair.b.encrypt_rtp(&rtp_test_packet(41)).unwrap();
        let events = pair.a.handle_datagram(b_new, &p, now).unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 41),
            "{events:?}"
        );

        pair.a.close(now);
        let mut closed = false;
        while let Some(d) = pair.a.poll_transmit() {
            assert_eq!(d.peer, b_new);
            closed |= pair
                .b
                .handle_datagram(a_new, &d.bytes, now)
                .unwrap()
                .iter()
                .any(|e| matches!(e, MediaEvent::DtlsClosed));
        }
        assert!(
            closed,
            "close_notify must reach the peer at its new address"
        );
    }

    fn bad_dtls_records() -> Vec<Vec<u8>> {
        let mut records = Vec::new();
        for content_type in [20u8, 21, 22, 23, 63] {
            records.push(vec![
                content_type,
                0xFE,
                0xFD,
                0,
                1,
                0,
                0,
                0,
                0,
                0,
                9,
                0,
                3,
                1,
                2,
                3,
            ]);
            records.push(vec![content_type, 0xFE, 0xFD]);
            records.push(vec![content_type; 40]);
        }
        records
    }

    /// A malformed record from the selected address is discarded (RFC 6347 §4.1.2.7) and
    /// counted; the association survives and media still flows.
    #[test]
    fn bad_dtls_records_are_discarded_not_a_teardown() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        for record in bad_dtls_records() {
            let events = pair
                .b
                .handle_datagram(pair.a_addr, &record, test_now())
                .unwrap_or_else(|e| panic!("record {record:02x?} ended the session: {e}"));
            assert!(
                events.iter().all(|e| !matches!(e, MediaEvent::DtlsClosed)),
                "{events:?}"
            );
        }
        let protected = pair.a.encrypt_rtp(&rtp_test_packet(60)).unwrap();
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 60),
            "{events:?}"
        );
    }

    #[test]
    fn bad_dtls_records_past_the_callers_bound_end_the_association() {
        let mut pair = loopback_pair();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        let record = [20u8, 0xFE, 0xFD];
        for consecutive in 1..=pair.b.max_consecutive_bad_dtls_records {
            let events = pair
                .b
                .handle_datagram(pair.a_addr, &record, test_now())
                .expect("within the bound a bad record is discarded");
            assert!(
                matches!(
                    &events[..],
                    [MediaEvent::DtlsRecordDiscarded { consecutive: n, .. }] if *n == consecutive
                ),
                "{events:?}"
            );
        }
        assert!(
            pair.b
                .handle_datagram(pair.a_addr, &record, test_now())
                .is_err(),
            "one past the bound gives the association up"
        );
    }

    /// Audit-22 #3004: an ICE restart with only one of the peer's new
    /// credentials supplied is refused *before* anything is installed. Bite
    /// test: weakening the guard's `||` to `&&` accepts a call with one empty
    /// credential, and the local credentials then change (a restart the peer
    /// never agreed to).
    #[test]
    fn ice_restart_refuses_a_half_supplied_remote_credential() {
        let mut transport =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        let local_ufrag = transport.ice.get_local_credentials().ufrag.clone();
        let local_pwd = transport.ice.get_local_credentials().pwd.clone();
        let remote_ufrag = transport
            .ice
            .get_remote_credentials()
            .unwrap()
            .ufrag
            .clone();
        let remote_pwd = transport.ice.get_remote_credentials().unwrap().pwd.clone();

        let (new_ufrag, new_pwd) = ("restart0ufrag", "restart-ice-password-00000");
        for (peer_ufrag, peer_pwd) in [("", new_pwd), (new_ufrag, "")] {
            let result =
                transport.restart_ice(new_ufrag, new_pwd, peer_ufrag, peer_pwd, test_now());
            assert!(
                matches!(result, Err(Error::Media(MediaError::Other(_)))),
                "({peer_ufrag:?}, {peer_pwd:?}) must be refused: {result:?}"
            );
            let local = transport.ice.get_local_credentials();
            assert_eq!(
                (local.ufrag.as_str(), local.pwd.as_str()),
                (local_ufrag.as_str(), local_pwd.as_str())
            );
            let remote = transport.ice.get_remote_credentials().unwrap();
            assert_eq!(
                (remote.ufrag.as_str(), remote.pwd.as_str()),
                (remote_ufrag.as_str(), remote_pwd.as_str())
            );
        }
    }

    #[test]
    fn dtls_from_non_selected_address_is_ignored() {
        let mut pair = loopback_pair();
        let a_dtls_datagrams = pump_until_both_complete(&mut pair, Duration::from_secs(8));
        assert!(!a_dtls_datagrams.is_empty());
        let intruder_addr: SocketAddr = "127.0.0.1:59999".parse().unwrap();

        // A DTLS ClientHello from an address that is not the selected ICE
        // pair's produces no event, and nothing is ever sent back to it.
        let events = pair
            .a
            .handle_datagram(intruder_addr, &a_dtls_datagrams[0], test_now())
            .unwrap();
        assert!(
            events.is_empty(),
            "DTLS from a non-selected address must produce no events"
        );
        while let Some(dgram) = pair.a.poll_transmit() {
            assert_ne!(
                dgram.peer, intruder_addr,
                "must not answer DTLS at a non-selected address"
            );
        }

        // The SRTP keys are unchanged: the real peer's media still decrypts.
        let protected = pair.b.encrypt_rtp(&rtp_test_packet(9)).unwrap();
        let events = pair
            .a
            .handle_datagram(pair.b_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 9),
            "media from the real peer must still decrypt afterwards: {events:?}"
        );

        // And before any pair is selected at all, DTLS datagrams are dropped
        // too — a fresh transport never even starts an association.
        let mut fresh =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        let events = fresh
            .handle_datagram(pair.b_addr, &a_dtls_datagrams[0], test_now())
            .unwrap();
        assert!(events.is_empty());
        while let Some(dgram) = fresh.poll_transmit() {
            assert_ne!(
                dgram.peer, pair.b_addr,
                "no association may start before ICE selects a pair"
            );
        }
    }

    /// Audit-22 #3002: the installed-keys guard in
    /// [`MediaTransport::on_dtls_handshake_complete`]. A second DTLS
    /// association that presents the peer's genuine certificate (so the
    /// RFC 8122 §5 fingerprint check passes) but completes from a different
    /// 5-tuple must be refused, and the original SRTP keys must keep
    /// decrypting. The second association is driven through the endpoint
    /// directly: [`MediaTransport::handle_datagram`] maps every datagram from
    /// the selected pair onto the live association, so no datagram can open
    /// another one. Bite test: flipping the guard's `!=` to `==` lets the
    /// second association install its keys, after which the real peer's
    /// media no longer unprotects.
    #[test]
    fn a_second_dtls_handshake_from_another_address_cannot_replace_srtp_keys() {
        let a_addr = reserve_loopback_addr();
        let b_addr = reserve_loopback_addr();
        let d_addr = reserve_loopback_addr();
        let cert_a = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let cert_b = Certificate::generate_self_signed(
            vec!["localhost".to_string()],
            test_crypto().crypto(),
        )
        .unwrap();
        let fp_a = sha256_fingerprint(cert_a.certificate[0].as_ref());
        let fp_b = sha256_fingerprint(cert_b.certificate[0].as_ref());

        let mut pair = LoopbackPair {
            a: transport_with_certificate(
                MediaTransportConfig {
                    local_addr: a_addr,
                    local_ice_ufrag: "guarda0ufrag".into(),
                    local_ice_pwd: "guarda-ice-password-0000000".into(),
                    remote_ice_ufrag: "guardb0ufrag".into(),
                    remote_ice_pwd: "guardb-ice-password-0000000".into(),
                    is_controlling: true,
                    local_setup: SetupRole::Active,
                    stun_server: None,
                    remote_fingerprint: format!("sha-256 {fp_b}"),
                },
                cert_a,
                MAX_REMOTE_CANDIDATES,
            ),
            b: transport_with_certificate(
                MediaTransportConfig {
                    local_addr: b_addr,
                    local_ice_ufrag: "guardb0ufrag".into(),
                    local_ice_pwd: "guardb-ice-password-0000000".into(),
                    remote_ice_ufrag: "guarda0ufrag".into(),
                    remote_ice_pwd: "guarda-ice-password-0000000".into(),
                    is_controlling: false,
                    local_setup: SetupRole::Passive,
                    stun_server: None,
                    remote_fingerprint: format!("sha-256 {fp_a}"),
                },
                cert_b.clone(),
                MAX_REMOTE_CANDIDATES,
            ),
            a_addr,
            b_addr,
        };
        pair.a
            .add_remote_candidate(&pair.b.local_candidates()[0])
            .unwrap();
        pair.b
            .add_remote_candidate(&pair.a.local_candidates()[0])
            .unwrap();
        pump_until_both_complete(&mut pair, Duration::from_secs(8));

        // The second association holds B's certificate (a relay, or the same
        // host reached on another port) but sits at a different address.
        let mut second = transport_with_certificate(
            MediaTransportConfig {
                local_addr: d_addr,
                local_ice_ufrag: "guardb1ufrag".into(),
                local_ice_pwd: "guardb-ice-password-1111111".into(),
                remote_ice_ufrag: "guarda0ufrag".into(),
                remote_ice_pwd: "guarda-ice-password-0000000".into(),
                is_controlling: false,
                local_setup: SetupRole::Passive,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {fp_a}"),
            },
            cert_b,
            MAX_REMOTE_CANDIDATES,
        );

        // ICE has re-nominated the second 5-tuple on both sides; DTLS follows
        // the selected pair (`handle_dtls_datagram`'s address gate), and this
        // side (Active) dials the handshake.
        pair.a.selected_pair_addr = Some(d_addr);
        second.selected_pair_addr = Some(a_addr);
        let start = test_now();
        pair.a
            .maybe_start_active_dtls(pair.a.now_at(start), d_addr)
            .unwrap();

        let mut now = start;
        let mut guard_error = None;
        let mut second_done = false;
        while now.saturating_duration_since(start) <= Duration::from_secs(8)
            && guard_error.is_none()
            && !second_done
        {
            let mut progressed = false;
            while let Some(dgram) = pair.a.poll_transmit() {
                if dgram.peer != d_addr {
                    continue;
                }
                match second.handle_datagram(a_addr, &dgram.bytes, now) {
                    Ok(events) => {
                        second_done |= events
                            .iter()
                            .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
                    }
                    Err(_) => second_done = true,
                }
                progressed = true;
            }
            while let Some(dgram) = second.poll_transmit() {
                let read = pair
                    .a
                    .dtls
                    .read(
                        pair.a.now_at(now),
                        d_addr,
                        None::<EcnCodepoint>,
                        BytesMut::from(&dgram.bytes[..]),
                    )
                    .expect("the second association reads its peer's flight");
                if read
                    .iter()
                    .any(|e| matches!(e, EndpointEvent::HandshakeComplete))
                {
                    guard_error = pair.a.on_dtls_handshake_complete(d_addr).err();
                    break;
                }
                progressed = true;
            }
            if guard_error.is_some() || second_done {
                break;
            }
            if !progressed {
                let (Some(a_next), Some(d_next)) = (pair.a.next_deadline(), second.next_deadline())
                else {
                    break;
                };
                let next = a_next.min(d_next);
                now = pair
                    .a
                    .stamp_of(next)
                    .checked_add(Duration::from_millis(1))
                    .map_or_else(|| pair.a.stamp_of(next), |plus| plus.max(now));
                pair.a.on_deadline(now);
                second.on_deadline(now);
            }
        }

        let err = guard_error.expect(
            "a second DTLS association completing from another address must be refused, \
             not install its keys",
        );
        let message = format!("{err}");
        assert!(
            message.contains("ignoring dtls handshake completed"),
            "unexpected refusal: {message}"
        );

        // The original association's keys are untouched: B's media still
        // unprotects under them once the original pair is selected again.
        pair.a.selected_pair_addr = Some(b_addr);
        let protected = pair.b.encrypt_rtp(&rtp_test_packet(12)).unwrap();
        let events = pair
            .a
            .handle_datagram(b_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 12),
            "the original peer's SRTP keys must survive a second association: {events:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Remote-candidate cap vs. `rtc-ice`'s own peer-reflexive candidate
    // creation. RFC 8445 §19.5.1 / §6.1.2.5: `rtc-ice` 0.20.0 authenticates
    // (USERNAME + MESSAGE-INTEGRITY) and admits a STUN Binding Request from
    // *any* source address, creating a new peer-reflexive remote candidate
    // for one it doesn't already recognize — entirely bypassing
    // `add_remote_candidate`'s own cap, since that method is never called
    // for it. The untrusted peer (any WHEP viewer) already knows
    // ice-ufrag/ice-pwd from the negotiated SDP, so it can authenticate as
    // many requests as it likes from as many source ports as it likes.
    // -----------------------------------------------------------------------

    /// Build an authenticated STUN Binding Request (RFC 8489 §7.3, class
    /// `CLASS_REQUEST`) exactly as `rtc-ice`'s own inbound check
    /// (`agent::mod::handle_inbound`'s `assert_inbound_username` /
    /// `assert_inbound_message_integrity`) verifies one: USERNAME
    /// `"{local_ufrag}:{remote_ufrag}"` (the receiving side's own ufrag,
    /// then the ufrag it was configured to expect from its peer) and
    /// MESSAGE-INTEGRITY keyed with the receiving side's local ICE
    /// password — the two credentials an SDP-holding peer already has.
    fn authenticated_binding_request(
        local_ufrag: &str,
        remote_ufrag: &str,
        local_pwd: &str,
    ) -> Vec<u8> {
        authenticated_stun(
            rtc_stun::message::BINDING_REQUEST,
            &format!("{local_ufrag}:{remote_ufrag}"),
            local_pwd,
        )
    }

    /// A STUN message of `msg_type` carrying a valid USERNAME and a
    /// MESSAGE-INTEGRITY keyed with `pwd` (RFC 8489 §14.5 / §14.9).
    fn authenticated_stun(
        msg_type: rtc_stun::message::MessageType,
        username: &str,
        pwd: &str,
    ) -> Vec<u8> {
        use rtc_stun::attributes::ATTR_USERNAME;
        use rtc_stun::fingerprint::FINGERPRINT;
        use rtc_stun::integrity::MessageIntegrity;
        use rtc_stun::message::{Message, TransactionId};
        use rtc_stun::textattrs::Username;

        let crypto = test_crypto();
        let mut msg = Message::new();
        msg.build(&[
            Box::new(msg_type),
            Box::new(TransactionId::new()),
            Box::new(Username::new(ATTR_USERNAME, username.to_string())),
            Box::new(MessageIntegrity::new_short_term_integrity_with_provider(
                pwd.to_string(),
                crypto.crypto(),
            )),
            Box::new(FINGERPRINT),
        ])
        .expect("build authenticated stun message");
        msg.raw
    }

    /// Audit-22 #3004: `check_is_authenticated` decides whether a datagram
    /// from a new source address may bind this session's 5-tuple, so it must
    /// insist on all three of: a well-formed STUN message, the Binding
    /// method, and the request class. Bite test: weakening the `||` chain to
    /// `&&` lets a Binding *response* or a TURN Allocate request carrying
    /// valid credentials through — and a peer that can answer a check (or
    /// ask for an allocation) never proved it is the ICE peer.
    #[test]
    fn stun_authentication_accepts_only_an_authenticated_binding_request() {
        use rtc_stun::message::{BINDING_SUCCESS, CLASS_REQUEST, METHOD_ALLOCATE, MessageType};

        let transport =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        let username = "localufrag0:remoteufrag0";
        let pwd = "localicepassword1234567";

        let request = authenticated_stun(rtc_stun::message::BINDING_REQUEST, username, pwd);
        assert!(transport.check_is_authenticated(&request));

        assert!(
            !transport.check_is_authenticated(&request[..12]),
            "a truncated datagram is not a STUN message"
        );
        assert!(
            !transport.check_is_authenticated(&authenticated_stun(BINDING_SUCCESS, username, pwd)),
            "a Binding response is not a request the peer sent"
        );
        assert!(
            !transport.check_is_authenticated(&authenticated_stun(
                MessageType {
                    method: METHOD_ALLOCATE,
                    class: CLASS_REQUEST,
                },
                username,
                pwd,
            )),
            "an Allocate request is not a connectivity check"
        );
    }

    #[test]
    fn stun_from_new_addresses_is_capped_and_original_peer_still_flows() {
        // Bite test: run this against the unfixed code (no
        // `known_remote_addrs` gate in `handle_stun_datagram`) and it fails.
        // `pair.b.ice.get_remote_candidates_stats(test_now())` is `rtc-ice`'s own
        // public stats accessor — it walks the agent's private
        // `remote_candidates` list directly, so it observes the *real*
        // peer-reflexive-candidate growth this fix is supposed to stop, not
        // just this crate's own bookkeeping. Pre-fix, this reached 11 (1
        // explicit + 10 authenticated peer-reflexive admissions), not
        // `small_cap`.
        let small_cap = 3;
        let mut pair = loopback_pair_with_max_remote(small_cap);
        pump_until_both_complete(&mut pair, Duration::from_secs(8));

        // B already knows exactly one remote candidate (A's host address,
        // added by `loopback_pair_with_max_remote`).
        assert_eq!(
            pair.b
                .ice
                .get_remote_candidates_stats(pair.b.now_at(test_now()))
                .len(),
            1
        );
        assert_eq!(pair.b.known_remote_addrs.len(), 1);

        // Any WHEP viewer already knows B's ufrag/pwd (both are plain SDP
        // attributes) and B's expected remote ufrag (ditto) — but not a real
        // ICE candidate address: ten new local UDP sockets stand in for ten
        // distinct, never-negotiated source ports.
        let new_source_request = authenticated_binding_request(
            "loopb0ufrag",
            "loopa0ufrag",
            "loopb-ice-password-0000000",
        );
        for _ in 0..10 {
            let new_source_addr = reserve_loopback_addr();
            pair.b
                .handle_datagram(new_source_addr, &new_source_request, test_now())
                .expect("a capped-and-dropped datagram must not error");
        }

        let remote_candidates = pair
            .b
            .ice
            .get_remote_candidates_stats(pair.b.now_at(test_now()))
            .len();
        assert!(
            remote_candidates <= small_cap,
            "at most {small_cap} remote candidates may ever be tracked by the agent, got {remote_candidates}"
        );
        assert!(
            pair.b.known_remote_addrs.len() <= small_cap,
            "at most {small_cap} remote candidates may ever be tracked, got {}",
            pair.b.known_remote_addrs.len()
        );

        // Media from the original, legitimate peer must still flow — the
        // cap must reject only the new/unauthorized addresses, not disturb
        // the already-established session.
        let protected = pair.a.encrypt_rtp(&rtp_test_packet(42)).unwrap();
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &protected, test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 42),
            "original peer's media must still flow after the flood of new-source requests: {events:?}"
        );
    }

    /// A STUN Binding Request with neither `USERNAME` nor `MESSAGE-INTEGRITY`:
    /// the "first byte 0/1 suffices" datagram any host able to reach the media
    /// port can send.
    fn unauthenticated_binding_request() -> Vec<u8> {
        use rtc_stun::fingerprint::FINGERPRINT;
        use rtc_stun::message::{BINDING_REQUEST, Message, TransactionId};

        let mut msg = Message::new();
        msg.build(&[
            Box::new(BINDING_REQUEST),
            Box::new(TransactionId::new()),
            Box::new(FINGERPRINT),
        ])
        .expect("build unauthenticated stun binding request");
        msg.raw
    }

    /// Audit 20 finding 11: a source address may only consume the
    /// [`MAX_REMOTE_CANDIDATES`] budget once its check is authenticated, so
    /// junk or spoofed STUN cannot crowd out the peer's own peer-reflexive
    /// address. Bite test: pre-fix the insert preceded the ICE agent's
    /// USERNAME + MESSAGE-INTEGRITY checks, so the flood exhausted the cap and
    /// the peer's genuine check from a new address was dropped.
    #[test]
    fn unauthenticated_stun_from_new_addresses_does_not_consume_the_cap() {
        let small_cap = 3;
        let mut pair = loopback_pair_with_max_remote(small_cap);
        pump_until_both_complete(&mut pair, Duration::from_secs(8));
        assert_eq!(pair.b.known_remote_addrs.len(), 1);

        // A bare check names no session, and one naming B's real ufrags still
        // cannot carry a MESSAGE-INTEGRITY the peer alone can compute.
        let bare = unauthenticated_binding_request();
        let spoofed = authenticated_binding_request(
            "loopb0ufrag",
            "loopa0ufrag",
            "wrong-ice-password-00000000",
        );
        for _ in 0..small_cap {
            let _ = pair
                .b
                .handle_datagram(reserve_loopback_addr(), &bare, test_now());
            let _ = pair
                .b
                .handle_datagram(reserve_loopback_addr(), &spoofed, test_now());
        }
        assert_eq!(
            pair.b.known_remote_addrs.len(),
            1,
            "an unauthenticated check must not consume a remote-address slot"
        );

        let genuine = authenticated_binding_request(
            "loopb0ufrag",
            "loopa0ufrag",
            "loopb-ice-password-0000000",
        );
        let new_peer_addr = reserve_loopback_addr();
        pair.b
            .handle_datagram(new_peer_addr, &genuine, test_now())
            .expect("the peer's authenticated check must be accepted");
        assert!(
            pair.b.known_remote_addrs.contains(&new_peer_addr),
            "the peer's genuine check from a new address must still be admitted"
        );
    }
}
