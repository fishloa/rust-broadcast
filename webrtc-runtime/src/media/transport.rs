//! [`MediaTransport`] — see the `media` module doc for the full picture.

use broadcast_core::stage;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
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
use rtc_ice::candidate::candidate_pair::CandidatePairState;
use rtc_ice::candidate::candidate_server_reflexive::CandidateServerReflexiveConfig;
use rtc_ice::candidate::{CandidateConfig, CandidateType, unmarshal_candidate};
use rtc_ice::mdns::MulticastDnsMode;
use rtc_shared::error::Error as SharedError;
use rtc_shared::{EcnCodepoint, TaggedBytesMut, TransportContext, TransportProtocol};
use rtc_srtp::context::Context as SrtpContext;
use rtc_srtp::protection_profile::ProtectionProfile;
use rtc_stun::attributes::{ATTR_USE_CANDIDATE, ATTR_USERNAME};
use rtc_stun::integrity::MessageIntegrity;
use rtc_stun::message::{CLASS_REQUEST, METHOD_BINDING, Message};
use rtc_stun::textattrs::TextAttribute;
use sansio::Protocol;
use sdp_types::{Attribute, Fingerprint, HashFunc, Session, TypedAttribute};
use sha2::{Digest, Sha256};

use crate::Error;
use crate::error::MediaError;
use crate::ice_fragment::MAX_ICE_CREDENTIAL_CHARS;
use crate::media::gather::StunGather;
use crate::media::peer_cert::{longest_message_in_datagram, unsupported_curve_in_datagram};
use crate::media::srtp_reader::{ReadKeys, Refusal, SrtpReader};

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
/// Once 2^48 SRTP packets or 2^31 SRTCP packets are secured under one key,
/// whichever comes first, key management must supply new master keys (old
/// keys may not be reused) or the session must end.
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
/// Reordering can bring packets protected under the old keys onto the wire
/// after a completed handshake, so receivers should hold both key sets for a
/// while to decrypt and verify older packets; keys should be kept for one
/// maximum segment lifetime (MSL).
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

/// UDP check targets one browser has on one IP address in one ICE generation, counted at the
/// busiest: a TURN server that relays for two network interfaces over UDP, TCP and TLS each. The
/// other shared addresses hold fewer: a NAT has four (two interfaces, two STUN servers, a port for
/// each), an IPv6 /64 four host candidates (two interfaces, a stable and a temporary address).
const TARGETS_PER_IP_PER_GENERATION: usize = 6;
/// Source ports a NAT may give the peer's own checks that no candidate named.
const LEARNED_TARGETS_PER_IP: usize = 2;

/// Embedded: one generation, no network change. Provisional until measured (#4834): a WHIP/WHEP session would exercise it.
const TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_EMBEDDED: usize =
    TARGETS_PER_IP_PER_GENERATION + LEARNED_TARGETS_PER_IP;
/// Device: two generations, one network change.
const TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_DEVICE: usize =
    2 * TARGETS_PER_IP_PER_GENERATION + LEARNED_TARGETS_PER_IP;
/// Server: three generations, two network changes behind the same address.
const TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_SERVER: usize =
    3 * TARGETS_PER_IP_PER_GENERATION + LEARNED_TARGETS_PER_IP;
/// Headend: the same; the number is what a browser sends, not what the host can hold.
const TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_HEADEND: usize =
    TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_SERVER;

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

/// Embedded: one video with a retransmission stream and FEC, audio and the peer's own receiver
/// reports are five sources; twice that while all of them change SSRC, and room beyond.
const TRANSPORT_MAX_SSRCS_EMBEDDED: usize = 16;
/// Device: three simulcast layers with a retransmission stream each, FEC, audio and the peer's own
/// receiver reports are nine sources; twice that while all of them change SSRC, and room beyond.
const TRANSPORT_MAX_SSRCS_DEVICE: usize = 32;
/// Server: the same for three such senders on one connection.
const TRANSPORT_MAX_SSRCS_SERVER: usize = 64;
/// Headend: the same; the number is what a peer sends, not what the host can hold.
const TRANSPORT_MAX_SSRCS_HEADEND: usize = TRANSPORT_MAX_SSRCS_SERVER;

/// Embedded: a chain of four certificates with RSA-2048 keys, about 1 KiB each, twice over.
const TRANSPORT_MAX_DTLS_MESSAGE_EMBEDDED: usize = 8 << 10;
/// Device: the same with RSA-4096 keys, about 2 KiB each. A browser's one certificate is under 1 KiB.
const TRANSPORT_MAX_DTLS_MESSAGE_DEVICE: usize = 16 << 10;
/// Server: the same; every message of an unfinished handshake is read again for each datagram, so
/// a larger one costs time.
const TRANSPORT_MAX_DTLS_MESSAGE_SERVER: usize = TRANSPORT_MAX_DTLS_MESSAGE_DEVICE;
/// Headend: the same; the number is what a peer sends, not what the host can hold.
const TRANSPORT_MAX_DTLS_MESSAGE_HEADEND: usize = TRANSPORT_MAX_DTLS_MESSAGE_DEVICE;

/// Embedded: a client's three flights are under ten datagrams with one certificate; ten sendings.
const TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_EMBEDDED: usize = 128;
/// Device: the three flights with a 16 KiB certificate chain are about 25; ten sendings.
const TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_DEVICE: usize = 256;
/// Server: the same over a path that loses half of what is sent.
const TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_SERVER: usize = 512;
/// Headend: the same; the number is what a peer sends, not what the host can hold.
const TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_HEADEND: usize =
    TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_SERVER;

/// The part of the SSRC places [`MediaTransport::announce_ssrcs`] may keep is one in this many: the
/// rest is for sources no SDP names, such as simulcast layers sent with a `rid`.
const ANNOUNCED_SSRC_SHARE: usize = 2;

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
    /// The remote addresses one transport ever sends connectivity checks to: distinct candidate
    /// addresses and addresses learned from the peer's own checks together, over the whole
    /// session. An ICE restart does not start it over, so what a peer can have sent to addresses
    /// it only names stays bounded (RFC 8445 §19.5.1).
    pub max_remote_candidates: usize,
    /// How many of those may be on one IP address (ports of it), over the whole session; the
    /// addresses of one IPv6 /64 count as one. Bounds what a peer can have sent to one host it
    /// only names. Further candidates on that address are ignored, and so are checks from ports
    /// of it not seen before.
    pub max_remote_candidates_per_ip: usize,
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
    /// The longest DTLS handshake message read from the peer, in bytes. A datagram with a fragment
    /// of a longer one is discarded like a record that does not decode. The longest a genuine peer
    /// sends is its certificate chain.
    pub max_dtls_handshake_message: usize,
    /// How many DTLS datagrams are read from the peer before its handshake completes; further ones
    /// are discarded like records that do not decode. With
    /// [`Self::max_dtls_handshake_message`] it bounds the work of a handshake that never ends:
    /// each datagram may have the messages so far read again.
    pub max_dtls_handshake_datagrams: usize,
    /// The SSRCs whose SRTP state is held at a time. At the limit a new one takes the place of
    /// the longest silent, if that has sent nothing for 25 seconds (RFC 3550 §6.3.5) and was not
    /// announced ([`MediaTransport::announce_ssrcs`]); otherwise its packets are dropped
    /// ([`MediaEvent::SsrcRefused`]). A source in use never loses its place.
    ///
    /// The rollover count and replay list of a source go with its place, so nothing tells its
    /// packets from replays any more: unless it was announced, they are dropped until the keys
    /// change. The last 32 times this many that lost their place are remembered; one before them
    /// is taken for a new source, and recorded packets of it with it.
    ///
    /// It also bounds the SSRCs this side encrypts for ([`MediaTransport::encrypt_rtp`],
    /// [`MediaTransport::encrypt_rtcp`]): the write context keeps a rollover count and an SRTCP
    /// index for every SSRC it has sent under and never drops one, so a new SSRC past this many
    /// is refused with [`Error::Media`]. A sender that uses a few streams is far below it.
    pub max_ssrcs: usize,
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
            max_remote_candidates_per_ip: profile.select(
                TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_EMBEDDED,
                TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_DEVICE,
                TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_SERVER,
                TRANSPORT_MAX_REMOTE_CANDIDATES_PER_IP_HEADEND,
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
            max_dtls_handshake_message: profile.select(
                TRANSPORT_MAX_DTLS_MESSAGE_EMBEDDED,
                TRANSPORT_MAX_DTLS_MESSAGE_DEVICE,
                TRANSPORT_MAX_DTLS_MESSAGE_SERVER,
                TRANSPORT_MAX_DTLS_MESSAGE_HEADEND,
            ),
            max_dtls_handshake_datagrams: profile.select(
                TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_EMBEDDED,
                TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_DEVICE,
                TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_SERVER,
                TRANSPORT_MAX_DTLS_HANDSHAKE_DATAGRAMS_HEADEND,
            ),
            max_ssrcs: profile.select(
                TRANSPORT_MAX_SSRCS_EMBEDDED,
                TRANSPORT_MAX_SSRCS_DEVICE,
                TRANSPORT_MAX_SSRCS_SERVER,
                TRANSPORT_MAX_SSRCS_HEADEND,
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

    /// Replace [`Self::max_remote_candidates_per_ip`].
    #[must_use]
    pub const fn with_max_remote_candidates_per_ip(
        mut self,
        max_remote_candidates_per_ip: usize,
    ) -> Self {
        self.max_remote_candidates_per_ip = max_remote_candidates_per_ip;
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

    /// Replace [`Self::max_dtls_handshake_message`].
    #[must_use]
    pub const fn with_max_dtls_handshake_message(
        mut self,
        max_dtls_handshake_message: usize,
    ) -> Self {
        self.max_dtls_handshake_message = max_dtls_handshake_message;
        self
    }

    /// Replace [`Self::max_dtls_handshake_datagrams`].
    #[must_use]
    pub const fn with_max_dtls_handshake_datagrams(
        mut self,
        max_dtls_handshake_datagrams: usize,
    ) -> Self {
        self.max_dtls_handshake_datagrams = max_dtls_handshake_datagrams;
        self
    }

    /// Replace [`Self::max_ssrcs`].
    #[must_use]
    pub const fn with_max_ssrcs(mut self, max_ssrcs: usize) -> Self {
        self.max_ssrcs = max_ssrcs;
        self
    }

    /// Refuse a bound that cannot work: a `timer_floor` of zero removes the floor that stops
    /// [`MediaTransport::on_deadline`] spinning a core, a zero `max_remote_candidates`
    /// or `max_remote_candidates_per_ip` drops every datagram from every peer so ICE can never
    /// complete, a zero `max_dtls_handshake_message` or `max_dtls_handshake_datagrams` does the
    /// same to DTLS, and a zero `max_ssrcs` drops all media.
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
        if self.max_remote_candidates_per_ip == 0 {
            return Err(MediaError::InvalidBounds {
                field: "max_remote_candidates_per_ip",
                rule: "must be at least 1",
            });
        }
        for (field, value) in [
            (
                "max_dtls_handshake_message",
                self.max_dtls_handshake_message,
            ),
            (
                "max_dtls_handshake_datagrams",
                self.max_dtls_handshake_datagrams,
            ),
            ("max_ssrcs", self.max_ssrcs),
        ] {
            if value == 0 {
                return Err(MediaError::InvalidBounds {
                    field,
                    rule: "must be at least 1",
                });
            }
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
    /// The extension data, opaque at this layer (RFC 3550 §5.3.1 leaves the
    /// extension's format to the profile).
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
    /// (NACK, typed PLI, REMB, transport-cc) or RFC 3611 XR packets a browser
    /// receiver sends continuously — including as the *only* packet in a
    /// Reduced-Size RTCP datagram (RFC 5506 §4.1) — decode fine as
    /// [`MediaEvent::Rtcp`] (typed feedback or `rtp_packet::rtcp::RtcpPacket::Unknown`), so an SR/RR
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
    /// A packet was dropped because its SSRC has no place: either it is new,
    /// [`MediaTransportBounds::max_ssrcs`] sources have one and none of them can lose it, or it
    /// lost its place to another before. Reported for the first such packet of the session only.
    SsrcRefused {
        /// The SSRC without a place.
        ssrc: u32,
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
    srtp_read: Option<SrtpReader>,
    srtp_write: Option<SrtpContext>,
    /// The SSRCs [`Self::encrypt_rtp`] and [`Self::encrypt_rtcp`] have
    /// written under the current `srtp_write` context. The context keeps a
    /// rollover counter and an SRTCP index for each SSRC sent under it and
    /// never drops one, so the count is bounded by [`Self::max_ssrcs`]: an
    /// SSRC beyond it is refused rather than growing the context without end.
    write_ssrcs: HashSet<u32>,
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
    retired_srtp_read: Option<(SrtpReader, Instant)>,
    /// [`MediaTransportBounds::max_ssrcs`], for each of the two read contexts.
    max_ssrcs: usize,
    /// The SSRCs [`Self::announce_ssrcs`] keeps a place for.
    announced_ssrcs: HashSet<u32>,
    ssrc_refusal_reported: bool,
    gather: Option<StunGather>,
    /// The crypto provider (`rtc-crypto` 0.21 takes it explicitly everywhere:
    /// ICE agent, DTLS config/certificate, SRTP contexts), resolved once from
    /// the feature-selected default at construction.
    crypto_provider: Arc<dyn RTCCryptoProvider>,
    /// Check targets spent over the whole session, ICE restarts included:
    /// one for each address that entered [`Self::known_remote_addrs`] and
    /// each candidate the agent took. Capped at
    /// [`Self::max_remote_candidates`].
    check_targets: usize,
    /// The UDP ones of [`Self::check_targets`] by [`host_of`] their address,
    /// each at most [`Self::max_remote_candidates_per_ip`].
    check_targets_of: HashMap<IpAddr, usize>,
    /// An address other than the selected one that the peer nominated, with
    /// the nominating check: see [`Self::follow_nomination`].
    rival: Option<Nomination>,
    /// A nomination this transport already follows and the agent does not
    /// yet: see [`Self::move_agent`].
    unapplied: Option<Nomination>,
    /// RTCP compound packets [`Self::queue_rtcp`] accepted, written out
    /// (SRTCP-encrypted, to the selected remote address) by
    /// [`Self::poll_transmit`] ahead of the ICE/DTLS queues.
    queued_rtcp: VecDeque<Vec<u8>>,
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
    /// [`MediaTransportBounds::max_dtls_handshake_message`].
    max_dtls_handshake_message: usize,
    /// [`MediaTransportBounds::max_dtls_handshake_datagrams`].
    max_dtls_handshake_datagrams: usize,
    /// DTLS datagrams read while no association was established. Only
    /// [`Self::rekey`], this side's own doing, starts it over.
    dtls_handshake_datagrams: usize,
    /// Whether the DTLS association finished its handshake.
    dtls_established: bool,
    /// This transport's copy of [`MediaTransportBounds::max_remote_candidates`]
    /// (RFC 8445 §6.1.2.5's configurable cap).
    max_remote_candidates: usize,
    /// [`MediaTransportBounds::max_remote_candidates_per_ip`].
    max_remote_candidates_per_ip: usize,
    /// Every distinct remote `SocketAddr` of the current ICE generation, each
    /// one check target and no more: the address of each explicitly added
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

/// What counts as one host when its ports are counted: an IPv4 address, or the /64 of an IPv6 one,
/// since a single host has the whole prefix to choose addresses from (RFC 4291 §2.5.1).
fn host_of(addr: SocketAddr) -> IpAddr {
    match addr.ip().to_canonical() {
        IpAddr::V4(ip) => IpAddr::V4(ip),
        IpAddr::V6(ip) => {
            let [a, b, c, d, ..] = ip.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
    }
}

/// The peer's check that nominated the pair with the remote address `peer`
/// (`USE-CANDIDATE`, RFC 8445 §7.1.2).
struct Nomination {
    peer: SocketAddr,
    check: Vec<u8>,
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

fn media_err(ctx: &'static str, error: impl core::fmt::Display) -> Error {
    Error::Media(MediaError::Other(format!("{ctx}: {error}")))
}

/// Refuses remote ICE credentials longer than the grammar allows: every check
/// sent carries the ufrag, so its length multiplies what a peer can have sent.
fn check_remote_credentials(ufrag: &str, pwd: &str) -> Result<(), Error> {
    if ufrag.len() > MAX_ICE_CREDENTIAL_CHARS || pwd.len() > MAX_ICE_CREDENTIAL_CHARS {
        return Err(media_err(
            "remote ice credentials",
            format!(
                "longer than the {MAX_ICE_CREDENTIAL_CHARS} characters of RFC 8839 section 5.4"
            ),
        ));
    }
    Ok(())
}

fn build_ice_agent(
    config: &MediaTransportConfig,
    crypto_provider: Arc<dyn RTCCryptoProvider>,
    now: Instant,
) -> Result<IceAgent, Error> {
    let agent_config = AgentConfig {
        local_ufrag: config.local_ice_ufrag.clone(),
        local_pwd: config.local_ice_pwd.clone(),
        is_controlling: config.is_controlling,
        multicast_dns_mode: MulticastDnsMode::Disabled,
        candidate_types: vec![CandidateType::Host, CandidateType::ServerReflexive],
        ..Default::default()
    };
    let mut ice = IceAgent::new(now, Arc::new(agent_config), crypto_provider)
        .map_err(|e| media_err("new ice agent", e))?;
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
    .map_err(|e| media_err("build host candidate", e))?;
    ice.add_local_candidate(host_candidate)
        .map_err(|e| media_err("add host candidate", e))?;
    ice.start_connectivity_checks(
        now,
        config.is_controlling,
        config.remote_ice_ufrag.clone(),
        config.remote_ice_pwd.clone(),
    )
    .map_err(|e| media_err("start connectivity checks", e))?;
    Ok(ice)
}

fn build_dtls_config(
    certificate: Certificate,
    expected_remote_digest: [u8; FINGERPRINT_LEN],
    is_client: bool,
    crypto_provider: Arc<dyn RTCCryptoProvider>,
) -> Result<Arc<HandshakeConfig>, Error> {
    // RFC 5764 §4.1: is_client picks which handshake role rtc-dtls
    // builds this config for. `remote_addr: None` — this cut never sets
    // an explicit `server_name`. `with_insecure_skip_verify(true)` only
    // disables CA-chain verification (WebRTC has none — peers are
    // authenticated by the SDP-signalled fingerprint, RFC 8122 §5 /
    // RFC 5764 §5); the verify callback runs for both roles and accepts
    // only a leaf hashing to the configured remote-fingerprint digest.
    let verify_peer_certificate: VerifyPeerCertificateFn = Arc::new(move |certs, _chains| {
        if peer_cert_fingerprint_ok(certs, &expected_remote_digest) {
            Ok(())
        } else {
            Err(SharedError::ErrInvalidCertificate)
        }
    });
    let builder = ConfigBuilder::default()
        .with_crypto_provider(crypto_provider)
        .with_certificates(vec![certificate])
        .with_srtp_protection_profiles(vec![OFFERED_SRTP_PROFILE])
        .with_insecure_skip_verify(true)
        .with_verify_peer_certificate(Some(verify_peer_certificate));
    // The passive/server role must REQUIRE a client certificate: the
    // fingerprint check is the only authentication either side gets, so without
    // one an anonymous peer could complete the handshake.
    let builder = if is_client {
        builder
    } else {
        builder.with_client_auth(ClientAuthType::RequireAnyClientCert)
    };
    builder
        .build(is_client, None)
        .map(Arc::new)
        .map_err(|e| media_err("build dtls handshake config", e))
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
    /// [`MediaTransportConfig::local_setup`]), if a remote ICE credential is
    /// longer than [`MAX_ICE_CREDENTIAL_CHARS`], or if certificate generation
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
        check_remote_credentials(&config.remote_ice_ufrag, &config.remote_ice_pwd)?;
        let epoch = bounds.epoch;
        let now = instant_at(epoch, now);
        let is_client = config.local_setup == SetupRole::Active;

        let local_fingerprint = sha256_fingerprint(certificate.certificate[0].as_ref());
        let ice = build_ice_agent(&config, crypto_provider.clone(), now)?;
        let handshake_config = build_dtls_config(
            certificate,
            remote_fingerprint_digest,
            is_client,
            crypto_provider.clone(),
        )?;

        // Passive (DTLS server): the config is installed as the endpoint's
        // server_config, so an inbound ClientHello implicitly starts an
        // association. Active (DTLS client): `DtlsEndpoint::connect` dials
        // once ICE nominates a pair (see `Self::maybe_start_active_dtls`).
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
            queued_rtcp: VecDeque::new(),
            write_ssrcs: HashSet::new(),
            write_rtp_count: 0,
            write_rtcp_count: 0,
            read_rtp_count: 0,
            read_rtcp_count: 0,
            retired_srtp_read: None,
            max_ssrcs: bounds.max_ssrcs,
            announced_ssrcs: HashSet::new(),
            ssrc_refusal_reported: false,
            gather,
            crypto_provider,
            check_targets: 0,
            check_targets_of: HashMap::new(),
            rival: None,
            unapplied: None,
            epoch,
            max_remote_candidates: bounds.max_remote_candidates,
            max_remote_candidates_per_ip: bounds.max_remote_candidates_per_ip,
            timer_floor: bounds.timer_floor,
            replay_window: bounds.replay_window,
            max_consecutive_bad_dtls_records: bounds.max_consecutive_bad_dtls_records,
            consecutive_bad_dtls_records: 0,
            max_dtls_handshake_message: bounds.max_dtls_handshake_message,
            max_dtls_handshake_datagrams: bounds.max_dtls_handshake_datagrams,
            dtls_handshake_datagrams: 0,
            dtls_established: false,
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

    /// The remote address of the candidate pair ICE selected (RFC 8445
    /// §8.1.1), which passed a connectivity check: the one place to send
    /// media. `None` until a pair is selected and after the peer closed the
    /// DTLS association. It changes when the peer nominates another pair, so
    /// read it for each datagram.
    #[must_use]
    pub fn selected_remote_addr(&self) -> Option<SocketAddr> {
        self.selected_pair_addr
    }

    /// Add a remote ICE candidate (the candidate-attribute body, e.g. from
    /// `a=candidate:<this>` in the remote's SDP or a Trickle-ICE fragment).
    ///
    /// A candidate naming an address already checked adds nothing: checks go
    /// to an address once, however many candidates name it. Nor does one past
    /// [`MediaTransportBounds::max_remote_candidates_per_ip`].
    ///
    /// # Errors
    ///
    /// Also returns [`Error::Media`] once
    /// [`MediaTransportBounds::max_remote_candidates`] addresses have been
    /// admitted in this session (RFC 8445 §6.1.2.5) — every new address past
    /// the cap is rejected, never silently dropped.
    pub fn add_remote_candidate(&mut self, candidate: &str) -> Result<(), Error> {
        let c = unmarshal_candidate(candidate).map_err(|e| {
            Error::Media(MediaError::Other(format!(
                "unmarshal remote candidate {candidate:?}: {e}"
            )))
        })?;
        let addr = c.addr();
        let udp = c.network_type().is_udp();
        if self.known_remote_addrs.contains(&addr) || (udp && !self.host_has_room(addr)) {
            return Ok(());
        }
        if self.check_targets >= self.max_remote_candidates {
            let cap = self.max_remote_candidates;
            return Err(Error::Media(MediaError::Other(format!(
                "remote candidate count exceeds the {cap}-candidate cap (RFC 8445 §6.1.2.5)"
            ))));
        }
        let taken = self
            .ice
            .add_remote_candidate(c)
            .map_err(|e| Error::Media(MediaError::Other(format!("add remote candidate: {e}"))))?;
        if taken {
            self.check_targets += 1;
            if udp {
                self.spend_on_host(addr);
            }
        }
        Ok(())
    }

    /// Keep a place for the SSRCs the peer's SDP names (`a=ssrc`, RFC 5576 §4.1; see
    /// [`ParsedOffer::announced_ssrcs`](crate::offer::ParsedOffer::announced_ssrcs)): they are
    /// never dropped for [`MediaTransportBounds::max_ssrcs`], nor lose their state when silent.
    /// The first half of that many are kept, over the whole session; the others are treated like
    /// SSRCs nobody named.
    pub fn announce_ssrcs(&mut self, ssrcs: impl IntoIterator<Item = u32>) {
        let kept = self.max_ssrcs.div_ceil(ANNOUNCED_SSRC_SHARE);
        for ssrc in ssrcs {
            if self.announced_ssrcs.len() >= kept {
                return;
            }
            self.announced_ssrcs.insert(ssrc);
        }
    }

    fn host_has_room(&self, addr: SocketAddr) -> bool {
        self.check_targets_of
            .get(&host_of(addr))
            .is_none_or(|spent| *spent < self.max_remote_candidates_per_ip)
    }

    fn spend_on_host(&mut self, addr: SocketAddr) {
        self.known_remote_addrs.insert(addr);
        *self.check_targets_of.entry(host_of(addr)).or_default() += 1;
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
    /// [`MediaTransportBounds::max_remote_candidates`] budget goes on: it is
    /// the session's, not the generation's.
    ///
    /// `local_ufrag`/`local_pwd` are the credentials this side now
    /// advertises; `remote_ufrag`/`remote_pwd` are the peer's new ones.
    ///
    /// # Errors
    ///
    /// [`Error::Media`] if a credential is empty or too short for RFC 8445
    /// §5.4 (a `ufrag` of at least 24 bits, a `pwd` of at least 128 bits), or
    /// a remote one is longer than [`MAX_ICE_CREDENTIAL_CHARS`].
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
        check_remote_credentials(remote_ufrag, remote_pwd)?;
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
        self.known_remote_addrs.clear();
        self.rival = None;
        self.unapplied = None;
        Ok(())
    }

    /// The next outbound datagram to send, if any. Drains the ICE agent's,
    /// the DTLS endpoint's, and (while gathering) the STUN client's write
    /// queues, in that order.
    pub fn poll_transmit(&mut self) -> Option<Datagram> {
        if let Some(peer) = self.selected_pair_addr
            && let Some(bytes) = self.queued_rtcp.pop_front()
        {
            return Some(Datagram { peer, bytes });
        }
        if let Some(msg) = Protocol::poll_write(&mut self.ice) {
            return Some(Datagram {
                peer: msg.transport.peer_addr,
                bytes: msg.message.to_vec(),
            });
        }
        if let Some(msg) = self.dtls.poll_transmit() {
            let peer = match (self.dtls_association(), self.selected_pair_addr) {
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
        self.peer_check(data).is_some()
    }

    /// `data` as a check [`Self::check_is_authenticated`] accepts: whether it
    /// nominates its pair. `None` for anything else.
    fn peer_check(&self, data: &[u8]) -> Option<bool> {
        let remote = self.ice.get_remote_credentials()?;
        let local = self.ice.get_local_credentials();
        let mut message = Message::new();
        if message.unmarshal_binary(data).is_err()
            || message.typ.method != METHOD_BINDING
            || message.typ.class != CLASS_REQUEST
        {
            return None;
        }
        let username = TextAttribute::get_from_as(&message, ATTR_USERNAME).ok()?;
        let authentic = username.text == format!("{}:{}", local.ufrag, remote.ufrag)
            && MessageIntegrity::check(
                &mut message,
                local.pwd.as_bytes(),
                self.crypto_provider.crypto(),
            )
            .is_ok();
        authentic.then(|| message.contains(ATTR_USE_CANDIDATE))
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
            if self.check_targets >= self.max_remote_candidates || !self.host_has_room(peer) {
                return Ok(());
            }
            if self.check_is_authenticated(data) {
                self.check_targets += 1;
                self.spend_on_host(peer);
            }
        }

        self.feed_agent(now, peer, data, events)?;
        self.follow_nomination(now, peer, data)?;
        self.apply_nomination(now, peer, events)
    }

    fn feed_agent(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        data: &[u8],
        events: &mut Vec<MediaEvent>,
    ) -> Result<(), Error> {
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

    /// Whether a check this side sent to `peer` was answered.
    fn pair_is_valid(&self, now: Instant, peer: SocketAddr) -> bool {
        let remotes = self.ice.get_remote_candidates();
        self.ice
            .get_candidate_pairs_stats(now)
            .iter()
            .filter(|pair| pair.state == CandidatePairState::Succeeded)
            .any(|pair| {
                remotes
                    .iter()
                    .any(|c| c.id() == pair.remote_candidate_id && c.addr() == peer)
            })
    }

    /// Follow a controlling peer that nominates another pair than the
    /// selected one without an ICE restart, as browsers do when a better path
    /// opens or the first one dies. `rtc-ice` keeps the first nomination.
    ///
    /// A browser may nominate several pairs at once while it settles, and goes
    /// on nominating the one it uses. So the move needs a second check from
    /// the nominated address with no nomination of the selected one in
    /// between, and an answered check of our own to it.
    fn follow_nomination(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        data: &[u8],
    ) -> Result<(), Error> {
        let Some(selected) = self.selected_pair_addr else {
            return Ok(());
        };
        if self.ice.role() || self.ice.get_selected_candidate_pair().is_none() {
            return Ok(());
        }
        let Some(nominates) = self.peer_check(data) else {
            return Ok(());
        };
        if peer == selected {
            if nominates {
                self.rival = None;
            }
            return Ok(());
        }
        match self.rival.take_if(|rival| rival.peer == peer) {
            Some(rival) if self.pair_is_valid(now, peer) => {
                self.move_agent(now, rival)?;
                self.on_pair_selected(now, peer)
            }
            Some(rival) => {
                self.rival = Some(rival);
                Ok(())
            }
            None => {
                if nominates {
                    self.rival = Some(Nomination {
                        peer,
                        check: data.to_vec(),
                    });
                }
                Ok(())
            }
        }
    }

    /// Make the agent's selected pair the one of `nomination`, so its consent
    /// checks and its failure timer watch the address in use. The agent only
    /// selects anew after a restart; this one keeps both sides' credentials,
    /// so the peer sees nothing of it. The nomination is applied once the
    /// agent has an answer from the address again
    /// ([`Self::apply_nomination`]).
    fn move_agent(&mut self, now: Instant, nomination: Nomination) -> Result<(), Error> {
        let local = self.ice.get_local_credentials().clone();
        let remote = self.ice.get_remote_credentials().cloned();
        let candidate = self
            .ice
            .get_remote_candidates()
            .iter()
            .find(|c| c.addr() == nomination.peer)
            .cloned();
        let (Some(remote), Some(candidate)) = (remote, candidate) else {
            return Ok(());
        };
        self.ice
            .generate_restart_credentials(local.ufrag, local.pwd)
            .and_then(|()| self.ice.apply_restart(now, true))
            .and_then(|()| self.ice.set_remote_credentials(remote.ufrag, remote.pwd))
            .and_then(|()| self.ice.add_remote_candidate(candidate))
            .map_err(|e| media_err("follow nominated pair", e))?;
        self.unapplied = Some(nomination);
        Ok(())
    }

    fn apply_nomination(
        &mut self,
        now: Instant,
        peer: SocketAddr,
        events: &mut Vec<MediaEvent>,
    ) -> Result<(), Error> {
        if self.ice.get_selected_candidate_pair().is_some() {
            self.unapplied = None;
            return Ok(());
        }
        if !self.pair_is_valid(now, peer) {
            return Ok(());
        }
        match self.unapplied.take_if(|nomination| nomination.peer == peer) {
            Some(nomination) => self.feed_agent(now, peer, &nomination.check, events),
            None => Ok(()),
        }
    }

    /// ICE nominated a pair whose remote address is `remote` (RFC 8445 §6.2.1). RFC 5764 §5's
    /// identity check is only meaningful against the peer ICE actually nominated, so its
    /// address becomes the only source DTLS and media are accepted from, and where outbound
    /// datagrams go; then a first association is dialled if this side is the DTLS client.
    /// A later nomination of another address (an ICE restart after a network change) moves the
    /// live association there without a second handshake.
    fn on_pair_selected(&mut self, now: Instant, remote: SocketAddr) -> Result<(), Error> {
        self.selected_pair_addr = Some(remote);
        if self.srtp_write.is_some() || self.dtls.get_connections_keys().next().is_some() {
            return Ok(());
        }
        self.maybe_start_active_dtls(now, remote)
    }

    /// The address the DTLS endpoint keys the live association under: the one it was
    /// started with, which a later nomination of another address does not change.
    fn dtls_association(&self) -> Option<SocketAddr> {
        self.dtls_peer
            .or_else(|| self.dtls.get_connections_keys().next().copied())
    }

    fn dtls_association_key(&self, peer: SocketAddr) -> SocketAddr {
        self.dtls_association().unwrap_or(peer)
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
            self.stop_dtls(now, self.dtls_association_key(peer));
        }
        self.srtp_read = None;
        self.srtp_write = None;
        self.write_ssrcs.clear();
        self.retired_srtp_read = None;
        self.queued_rtcp.clear();
    }

    fn stop_dtls(&mut self, now: Instant, peer: SocketAddr) {
        self.dtls.stop(now, peer);
        self.dtls_established = false;
    }

    /// Counts a DTLS datagram that was not used, and gives the association up
    /// after too many in a row.
    fn discard_dtls(
        &mut self,
        now: Instant,
        association: SocketAddr,
        reason: MediaError,
        events: &mut Vec<MediaEvent>,
    ) -> Result<(), Error> {
        self.consecutive_bad_dtls_records += 1;
        if self.consecutive_bad_dtls_records > self.max_consecutive_bad_dtls_records {
            self.stop_dtls(now, association);
            return Err(Error::Media(reason));
        }
        events.push(MediaEvent::DtlsRecordDiscarded {
            consecutive: self.consecutive_bad_dtls_records,
            reason,
        });
        Ok(())
    }

    /// Why a datagram of an unfinished handshake is not given to `rtc-dtls`,
    /// which reads every message it holds again for each one it is given.
    fn handshake_datagram_over_limit(&mut self, data: &[u8]) -> Option<MediaError> {
        if self.dtls_handshake_datagrams >= self.max_dtls_handshake_datagrams {
            return Some(MediaError::Dtls(format!(
                "handshake not complete after {} datagrams",
                self.max_dtls_handshake_datagrams
            )));
        }
        self.dtls_handshake_datagrams += 1;
        let longest = longest_message_in_datagram(data);
        (longest > self.max_dtls_handshake_message).then(|| {
            MediaError::Dtls(format!(
                "handshake message of {longest} bytes, over the limit of {}",
                self.max_dtls_handshake_message
            ))
        })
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
        let association = self.dtls_association_key(peer);
        if !self.dtls_established
            && let Some(reason) = self.handshake_datagram_over_limit(data)
        {
            return self.discard_dtls(now, association, reason, events);
        }
        if self.srtp_write.is_none()
            && let Some(curve) = unsupported_curve_in_datagram(data)
        {
            self.stop_dtls(now, peer);
            return Err(Error::Media(MediaError::UnsupportedCertificateCurve {
                curve,
            }));
        }
        let peer = association;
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
                    let reason = MediaError::Other(format!("dtls read: {e}"));
                    if self.dtls.get_connection_state(peer).is_none() {
                        self.stop_dtls(now, peer);
                        return Err(Error::Media(reason));
                    }
                    return self.discard_dtls(now, peer, reason, events);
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
                    self.write_ssrcs.clear();
                    self.retired_srtp_read = None;
                    self.selected_pair_addr = None;
                    self.dtls_established = false;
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
            .map(|reader| reader.decrypt(now, &self.announced_ssrcs, is_rtcp, data))
        {
            Some(Ok(plaintext)) => {
                if is_rtcp {
                    self.read_rtcp_count += 1;
                } else {
                    self.read_rtp_count += 1;
                }
                events.push(media_event(is_rtcp, &plaintext));
            }
            Some(Err(current_err)) => {
                // The current context rejected the packet — exactly what
                // §5.2 says to expect from a packet reordered across a
                // rekey, still keyed under the master key `Self::rekey`
                // just retired. Try that before giving up.
                if let Some(event) = self.read_with_retired_key(now, is_rtcp, data) {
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
                match current_err {
                    Refusal::Packet(reason) => {
                        events.push(MediaEvent::AuthFailure { is_rtcp, reason });
                    }
                    Refusal::NoPlace { ssrc } if !self.ssrc_refusal_reported => {
                        self.ssrc_refusal_reported = true;
                        events.push(MediaEvent::SsrcRefused { ssrc });
                    }
                    Refusal::NoPlace { .. } => {}
                }
            }
            None => {
                // No current context at all (no handshake yet, or
                // mid-rekey) — try the retired one; if that fails too,
                // drop the packet silently, the same tolerance this
                // method always had for "SRTP arrived before the DTLS
                // handshake finished".
                events.extend(self.read_with_retired_key(now, is_rtcp, data));
            }
        }
    }

    fn read_with_retired_key(
        &mut self,
        now: Instant,
        is_rtcp: bool,
        data: &[u8],
    ) -> Option<MediaEvent> {
        let (reader, _deadline) = self.retired_srtp_read.as_mut()?;
        let plaintext = reader
            .decrypt(now, &self.announced_ssrcs, is_rtcp, data)
            .ok()?;
        Some(media_event(is_rtcp, &plaintext))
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

        let read_ctx = SrtpReader::new(
            ReadKeys {
                key: read_key.to_vec(),
                salt: read_salt.to_vec(),
                profile: srtp_profile,
                crypto: self.crypto_provider.clone(),
            },
            self.replay_window,
            self.max_ssrcs,
        )
        .map_err(Error::Media)?;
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
        self.write_ssrcs.clear();
        self.dtls_established = true;
        Ok(())
    }

    /// Encrypt an outbound RTP packet (RFC 3711) with the write-side SRTP
    /// context built once the DTLS handshake completes, ready to send as a
    /// UDP datagram to the peer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Media`] if the DTLS handshake has not completed yet
    /// (no write context exists), if `packet.ssrc` is a new SSRC past the
    /// [`MediaTransportBounds::max_ssrcs`] already encrypted for, or if
    /// `rtc-srtp` itself rejects the packet.
    pub fn encrypt_rtp(&mut self, packet: &rtp_packet::RtpPacket<'_>) -> Result<Vec<u8>, Error> {
        self.admit_write_ssrc(packet.ssrc.get())?;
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

    /// Whether `ssrc` may be encrypted for under the write context: an SSRC
    /// already written under it, or a new one while fewer than
    /// [`Self::max_ssrcs`] have been. The context's per-SSRC state is never
    /// dropped, so without this a sender that varies its SSRC would grow it
    /// without end.
    fn admit_write_ssrc(&mut self, ssrc: u32) -> Result<(), Error> {
        if self.write_ssrcs.contains(&ssrc) {
            return Ok(());
        }
        if self.write_ssrcs.len() >= self.max_ssrcs {
            return Err(Error::Media(MediaError::Other(format!(
                "srtp write: SSRC {ssrc} over the {}-SSRC limit (MediaTransportBounds::max_ssrcs)",
                self.max_ssrcs
            ))));
        }
        self.write_ssrcs.insert(ssrc);
        Ok(())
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
    /// (no write context exists), if the compound's sender SSRC is a new one
    /// past the [`MediaTransportBounds::max_ssrcs`] already encrypted for, or
    /// if `rtc-srtp` itself rejects the packet.
    pub fn encrypt_rtcp(
        &mut self,
        packet: &rtp_packet::rtcp::CompoundPacket,
    ) -> Result<Vec<u8>, Error> {
        if self.srtp_write.is_none() {
            return Err(Error::Media(MediaError::Other(
                "no srtp write context yet: dtls handshake has not completed".to_string(),
            )));
        }
        let plaintext = packet
            .try_to_bytes()
            .map_err(|e| Error::Media(MediaError::Other(format!("rtcp serialize: {e}"))))?;
        let ssrc = plaintext
            .get(4..8)
            .and_then(|bytes| bytes.try_into().ok())
            .map_or(0, u32::from_be_bytes);
        self.admit_write_ssrc(ssrc)?;
        let ctx = self.srtp_write.as_mut().ok_or_else(|| {
            Error::Media(MediaError::Other(
                "no srtp write context yet: dtls handshake has not completed".to_string(),
            ))
        })?;
        let protected = ctx
            .encrypt_rtcp(&plaintext)
            .map_err(|e| Error::Media(MediaError::Other(format!("srtcp encrypt: {e}"))))?;
        self.write_rtcp_count += 1;
        Ok(protected.to_vec())
    }

    /// Encrypt an outbound RTCP compound packet and queue it for
    /// [`Self::poll_transmit`], which sends it to the selected remote address
    /// ahead of anything ICE or DTLS queued. Nothing is queued while neither a
    /// write context nor a selected pair exists: `Ok(false)` says so and the
    /// packet is dropped, so a caller may call this without checking the
    /// handshake first.
    ///
    /// # Errors
    ///
    /// As [`Self::encrypt_rtcp`]: a write context exists and the compound's
    /// sender SSRC is past [`MediaTransportBounds::max_ssrcs`], or `rtc-srtp`
    /// rejects the packet.
    pub fn queue_rtcp(
        &mut self,
        packet: &rtp_packet::rtcp::CompoundPacket,
    ) -> Result<bool, Error> {
        if self.srtp_write.is_none() || self.selected_pair_addr.is_none() {
            return Ok(false);
        }
        let protected = self.encrypt_rtcp(packet)?;
        self.queued_rtcp.push_back(protected);
        Ok(true)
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
        self.queued_rtcp.clear();
        self.write_ssrcs.clear();
        self.write_rtp_count = 0;
        self.write_rtcp_count = 0;
        self.read_rtp_count = 0;
        self.read_rtcp_count = 0;
        self.dtls_handshake_datagrams = 0;

        self.stop_dtls(now, peer);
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

/// The [`MediaEvent`] of an authenticated SRTP or SRTCP plaintext.
///
/// `rtp_packet::rtcp::CompoundPacket` decodes RFC 4585/3611 feedback (typed PLI
/// and NACK, other feedback via `RtcpPacket::Unknown`, and RFC
/// 5506 Reduced-Size RTCP), so an RTCP parse failure
/// means the plaintext genuinely isn't a well-formed RTCP compound packet, not
/// a forged or corrupt datagram — see [`MediaEvent::RtcpUnsupported`].
fn media_event(is_rtcp: bool, plaintext: &[u8]) -> MediaEvent {
    if is_rtcp {
        return match rtp_packet::rtcp::CompoundPacket::parse(plaintext) {
            Ok(compound) => MediaEvent::Rtcp(compound),
            Err(e) => MediaEvent::RtcpUnsupported(e),
        };
    }
    match rtp_packet::RtpPacket::parse(plaintext) {
        Ok(pkt) => MediaEvent::Rtp(DecryptedRtp {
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
        }),
        Err(e) => MediaEvent::AuthFailure {
            is_rtcp,
            reason: MediaError::Other(format!("rtp parse: {e}")),
        },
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
/// the server decrypts inbound traffic only with the `client_write_*` keys;
/// the client decrypts inbound traffic only with the `server_write_*` keys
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
mod tests;
