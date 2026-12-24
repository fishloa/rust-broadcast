//! Server-side challenge + verify — the origin half of RFC 7235
//! (`WWW-Authenticate`/`Authorization`), RFC 7617 (Basic), RFC 7616 (Digest),
//! RFC 2326 §14 (RTSP's reuse of the same two schemes), and RFC 6750
//! (Bearer).
//!
//! [`crate::Authenticator`]/[`crate::respond`] are the *client* half: answer
//! a challenge. [`Verifier`] is the other side of the same handshake: an
//! origin (multimux's shared output auth gating every `/{stream}/…` route,
//! issue #663; or any other credentialed origin in this workspace) builds
//! one from a configured [`Credentials`] + realm, calls [`Verifier::challenge`]
//! for the `WWW-Authenticate` value to send on a `401`, and
//! [`Verifier::verify`] to check an incoming `Authorization` header.
//!
//! Promoted from `multimux`'s test-only mock auth server
//! (`multimux::testutil`, issue #663 "Finish client-side multi-scheme
//! auth"): that module's Digest verification was already a real,
//! independent RFC 7616 §3.4.1 computation (not a literal-string match)
//! purely to drive multimux's own client-side tests against something that
//! genuinely rejects wrong credentials. This module is that same
//! computation, promoted into the shared crate so it is the *production*
//! server-side verifier (multimux's output-auth middleware) rather than a
//! test-only fixture, and so no crate hand-rolls a second copy.
//!
//! # Verification per scheme
//!
//! - **Basic** (RFC 7617 §2): the header's base64 payload is decoded and
//!   compared, in constant time, against `"{username}:{password}"`.
//! - **Bearer** (RFC 6750 §2.1): the token is compared, in constant time,
//!   against the configured token.
//! - **Digest** (RFC 7616 §3.4.1): `HA1 = MD5(username:realm:password)`,
//!   `HA2 = MD5(method:digest-uri-value)`, `response =
//!   MD5(HA1:nonce:nc:cnonce:qop:HA2)` — `qop=auth`/`algorithm=MD5` only (the
//!   one shape every client in this workspace answers) — recomputed and
//!   compared, in constant time, against the client's `response` field.
//!   `digest-uri-value` is the client's own claimed `uri` field (RFC 7616
//!   §3.4.1: HA2 is always computed over what the client actually hashed),
//!   not the server's request URI — the two need not be textually identical,
//!   only to refer to the same request-target (see below). The client's
//!   claimed `uri` field must also match the actual request URI (RFC 7616
//!   §3.4.1: the server "SHOULD check" this), not merely be internally
//!   consistent with its own `response` — but RFC 7230 §5.3 permits a
//!   request-target in either origin-form (`/path`) or absolute-form
//!   (`scheme://authority/path`), and a legitimate client may hash either;
//!   [`digest_uri_matches`] accepts both representations of the same target
//!   while still rejecting a genuinely different one.
//!   The `Authorization` fields are read with `http-auth`'s
//!   `ChallengeParser` (RFC 7235 `auth-param` list): quoted-pairs are
//!   unescaped, parameter names are case-insensitive, and a repeated
//!   parameter or a second challenge is rejected. A non-ASCII user
//!   authenticates through the RFC 7616 §3.4.4 `username*` extended parameter
//!   (RFC 8187 `UTF-8''<pct-encoded>`); a raw non-ASCII `username` and
//!   `userhash=true` are rejected.
//! - **Forwarded** ([`Self::forwarded_from`], issue #663 extensibility wave part
//!   1): not an RFC 7235 challenge scheme at all — trusts that a fronting
//!   reverse proxy has already authenticated the caller and forwards the
//!   authenticated username in a configured header (conventionally
//!   `X-Forwarded-User`). Authenticated iff that header is present and
//!   non-empty **and** the transport peer ([`crate::RequestContext::peer_addr`])
//!   lies in the configured trusted-proxy list; a request from any other
//!   peer, or with no peer address, is refused, because that peer could set
//!   the header itself. **The listed proxies must strip any client-supplied
//!   copies of that header (and of the forwarded-for header, if configured)
//!   before forwarding** — this crate performs no such stripping and trusts
//!   [`crate::RequestContext::headers`] from a listed peer completely; a
//!   spoofed header from a listed proxy could otherwise set the header itself and
//!   bypass authentication entirely. [`Self::challenge`] returns just the
//!   bare scheme name for diagnostics (there is no challenge/response
//!   round-trip a direct client could answer).
//! - **SignedUrl** ([`Self::signed_url`], issue #747): a CDN-style,
//!   short-lived, tamper-proof token in the URL's own query string — no
//!   `Authorization` header at all, so a player can fetch segments without
//!   carrying a credential. See [`crate::signed_url`] for the full wire
//!   form, canonical string, and rejection semantics. Like `Forwarded`,
//!   [`Self::challenge`] returns just the bare scheme name — there is no
//!   `WWW-Authenticate` round-trip a client could answer for a query-string
//!   token.
//!
//! # Nonce handling (RFC 7616 §3.3 / §5.4)
//!
//! A `Digest` [`Verifier`] issues a fresh nonce on every
//! [`Verifier::challenge`] call: `issue-time ‖ issue-sequence ‖
//! HMAC-SHA256(secret, issue-time ‖ issue-sequence)`, hex-encoded, where
//! `secret` is drawn from the OS RNG once per verifier. A nonce is accepted
//! only if its HMAC checks out and it is younger than
//! [`DigestLimits::nonce_lifetime`]. Expiry is absolute; a correctly answered but
//! expired nonce is reported via [`Verifier::challenge_for`], whose challenge
//! then carries `stale=true`, so a compliant client retries with the new
//! nonce without re-prompting (RFC 7616 §3.3). Callers should answer a `401`
//! with [`Verifier::challenge_for`] rather than [`Verifier::challenge`].
//!
//! Replay: for each `(nonce, cnonce)` pair the verifier keeps the highest
//! `nc` accepted plus a bitmap of the [`NC_WINDOW`] values below it (the
//! RFC 4303 §3.4.3 anti-replay window), so requests pipelined on one pair may
//! arrive out of order, but no `nc` is accepted twice and one more than
//! [`NC_WINDOW`] below the highest is refused. At most
//! [`DigestLimits::nc_capacity`] pairs are tracked; past that the
//! least-recently-used pair is dropped, and any pair not in the table whose
//! nonce was issued no later than a dropped live one is answered as stale, so
//! a dropped pair can never be replayed.
//!
//! The Digest and signed-URL verifiers take their clock as a required argument
//! (the crate reads no clock itself); a clock that steps backwards is clamped to
//! the latest nonce issue time seen.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use headers::authorization::{Basic, Bearer, Credentials as HeaderCredentials};
use headers::{Authorization, Header, HeaderValue};
use hmac::digest::Key;
use hmac::{Hmac, KeyInit, Mac};
use http_auth::{ChallengeParser, ChallengeRef};
use lru::LruCache;
use md5::{Digest as _, Md5};
use percent_encoding::percent_decode_str;
use sha2::Sha256;
use url::{Position, Url};

use crate::constant_time_eq;
use crate::credentials::Credentials;
use crate::request::RequestContext;
use crate::signed_url::{self, SignedUrlKeySet};
use crate::trusted_proxy::TrustedProxy;

/// The outcome of [`Verifier::verify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthResult {
    /// The `Authorization` header (or absence of one) satisfies the
    /// verifier's configured credential.
    Ok,
    /// Missing, malformed, or wrong-credential `Authorization` — the caller
    /// should respond `401` with [`Verifier::challenge`].
    Unauthorized,
    /// The request carries more than one `Authorization` header, so which
    /// credential it means is ambiguous; the caller should respond `400`
    /// (RFC 9110 §5.3: `Authorization` is a single-value field).
    BadRequest,
}

/// Per-scheme state a [`Verifier`] holds — mirrors [`Credentials`] but adds
/// the realm (Basic/Digest) and the nonce secret + `nc` tracker (Digest; see
/// the module docs' nonce handling).
enum VerifierScheme {
    Basic {
        username: String,
        password: String,
        realm: String,
    },
    Digest {
        username: String,
        password: String,
        realm: String,
        nonces: DigestNonces,
        clock: Clock,
    },
    Bearer {
        token: String,
    },
    /// Reverse-proxy forwarded-auth (see the module docs) — no
    /// `Credentials`/realm/nonce at all, since there is no client-answered
    /// challenge for this scheme.
    Forwarded {
        user_header: String,
        forwarded_for_header: Option<String>,
        trusted_proxies: Vec<TrustedProxy>,
    },
    /// HMAC signed-URL (see the module docs / [`crate::signed_url`]) — no
    /// `Credentials`/realm/nonce either: the token lives in the request's own
    /// query string, verified against `keys`.
    SignedUrl {
        keys: SignedUrlKeySet,
        clock: Clock,
    },
}

/// Wipe the configured password/token on drop (issue #1142). The signed-URL
/// keys and the Digest nonce secret wipe themselves.
impl Drop for VerifierScheme {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        match self {
            VerifierScheme::Basic { password, .. } | VerifierScheme::Digest { password, .. } => {
                password.zeroize();
            }
            VerifierScheme::Bearer { token } => token.zeroize(),
            VerifierScheme::Forwarded { .. } | VerifierScheme::SignedUrl { .. } => {}
        }
    }
}

/// Challenges + verifies incoming requests against one configured
/// [`Credentials`] (RFC 7235 origin-side auth) — see the module docs.
pub struct Verifier {
    scheme: VerifierScheme,
}

/// The time source a [`Verifier`] reads nonce ages from.
type Clock = Box<dyn Fn() -> jiff::Timestamp + Send + Sync>;

/// Embedded: a short nonce life on a small device. No run-time cost: a timing or retry count.
const DIGEST_NONCE_LIFETIME_EMBEDDED: Duration = Duration::from_secs(60);
/// Device: one service's login window.
const DIGEST_NONCE_LIFETIME_DEVICE: Duration = Duration::from_secs(300);
/// Server: ten minutes, long enough for a stale nonce to be refreshed once without holding replay state all day.
const DIGEST_NONCE_LIFETIME_SERVER: Duration = Duration::from_secs(600);
/// Headend: a proxied caller's long replay window.
const DIGEST_NONCE_LIFETIME_HEADEND: Duration = Duration::from_secs(900);

/// Embedded: the smallest replay table. Provisional until measured (#4834): an authenticated request with cookies and challenges would exercise it.
const DIGEST_NC_CAPACITY_EMBEDDED: usize = 256;
/// Device: one playback client's challenges.
const DIGEST_NC_CAPACITY_DEVICE: usize = 1024;
/// Server: several callers' challenges.
const DIGEST_NC_CAPACITY_SERVER: usize = 4096;
/// Headend: many proxied callers' challenges.
const DIGEST_NC_CAPACITY_HEADEND: usize = 16 << 10;

/// The two numbers a Digest [`Verifier`] needs, both chosen by the caller
/// (RFC 7616 §5.4 leaves the nonce lifetime to the server).
///
/// `nonce_lifetime` is how long an issued nonce is accepted, measured from
/// issue: an older nonce is refused, and [`Verifier::challenge_for`] answers
/// it with `stale=true` so the client retries silently with a fresh nonce.
/// `nc_capacity` is how many `(nonce, cnonce)` pairs are tracked for replay
/// protection (minimum 1); each costs about 128 bytes (a 32-byte key hash
/// stored twice, 28 bytes of counters, and hash-map/B-tree overhead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DigestLimits {
    /// How long an issued nonce is accepted.
    pub nonce_lifetime: Duration,
    /// How many `(nonce, cnonce)` pairs are tracked.
    pub nc_capacity: usize,
}

impl DigestLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            nonce_lifetime: profile.select(
                DIGEST_NONCE_LIFETIME_EMBEDDED,
                DIGEST_NONCE_LIFETIME_DEVICE,
                DIGEST_NONCE_LIFETIME_SERVER,
                DIGEST_NONCE_LIFETIME_HEADEND,
            ),
            nc_capacity: profile.select(
                DIGEST_NC_CAPACITY_EMBEDDED,
                DIGEST_NC_CAPACITY_DEVICE,
                DIGEST_NC_CAPACITY_SERVER,
                DIGEST_NC_CAPACITY_HEADEND,
            ),
        }
    }

    /// Replace [`Self::nonce_lifetime`].
    #[must_use]
    pub const fn with_nonce_lifetime(mut self, nonce_lifetime: Duration) -> Self {
        self.nonce_lifetime = nonce_lifetime;
        self
    }

    /// Replace [`Self::nc_capacity`].
    #[must_use]
    pub const fn with_nc_capacity(mut self, nc_capacity: usize) -> Self {
        self.nc_capacity = nc_capacity;
        self
    }
}

/// Width of the per-pair `nc` anti-replay window: how far below the highest
/// accepted `nc` a not-yet-seen `nc` is still accepted (RFC 4303 §3.4.3).
pub const NC_WINDOW: u32 = u64::BITS;

/// Bytes of per-verifier HMAC key drawn from the OS RNG.
const NONCE_SECRET_LEN: usize = 32;
// `DigestNonces::mac` zero-pads the secret into one SHA-256 block (64 bytes).
const _: () = assert!(NONCE_SECRET_LEN <= 64);
/// Bytes of the big-endian issue time (seconds since the Unix epoch).
const NONCE_TIME_LEN: usize = 8;
/// Bytes of the big-endian per-verifier issue sequence number, so every
/// challenge gets a distinct nonce and nonces are totally ordered by issue.
const NONCE_SEQ_LEN: usize = 8;
/// Bytes of HMAC-SHA256 output.
const NONCE_MAC_LEN: usize = 32;
/// Bytes of the decoded nonce.
const NONCE_LEN: usize = NONCE_TIME_LEN + NONCE_SEQ_LEN + NONCE_MAC_LEN;
/// RFC 7616 §3.4: `nc-value = 8LHEX`.
const NC_HEX_LEN: usize = 8;

/// Radix of the hex digits in a Digest `nc`/nonce field (RFC 7616 §3.4).
const HEX_RADIX: u32 = 16;

/// Quote delimiters around an RFC 9110 §5.6.4 `quoted-string`.
const QUOTED_STRING_DELIMITERS: usize = 2;

/// Length of an RFC 8187 §3.2.1 `pct-encoded` escape: `%` plus two hex digits.
const PCT_ENCODED_LEN: usize = 3;

/// Offset of the second hex digit within a `pct-encoded` escape.
const PCT_SECOND_DIGIT_OFFSET: usize = 2;

/// Digest nonce secret plus the per-`(nonce, cnonce)` `nc` table.
struct DigestNonces {
    secret: [u8; NONCE_SECRET_LEN],
    lifetime_secs: u64,
    seen: Mutex<NcTable>,
}

impl Drop for DigestNonces {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

/// SHA-256 of `nonce ‖ cnonce` (the nonce has a fixed length, so this is
/// unambiguous) — keeps table entries small whatever the client sends.
type PairKey = [u8; NONCE_MAC_LEN];

/// When and in which order a nonce was issued.
#[derive(Clone, Copy)]
struct NonceStamp {
    time: u64,
    seq: u64,
}

struct NcEntry {
    stamp: NonceStamp,
    /// Highest `nc` accepted.
    highest: u32,
    /// Bit `i` set: `highest - 1 - i` has been accepted.
    window: u64,
    // No `last_used`: `LruCache` owns the use order.
}

impl NcEntry {
    /// Accepts `nc` if it has not been seen and is within the window.
    fn accept(&mut self, nc: u32) -> bool {
        if nc > self.highest {
            let shift = nc - self.highest;
            let old_highest = 1u64.checked_shl(shift - 1).unwrap_or(0);
            self.window = self.window.checked_shl(shift).unwrap_or(0) | old_highest;
            self.highest = nc;
            return true;
        }
        let below = self.highest - nc;
        if below == 0 || below > NC_WINDOW {
            return false;
        }
        let bit = 1u64 << (below - 1);
        if self.window & bit != 0 {
            return false;
        }
        self.window |= bit;
        true
    }
}

struct NcTable {
    /// Per-`(nonce, cnonce)` anti-replay state, in least-recently-used order.
    /// Unbounded as far as `lru` is concerned: the cap below is enforced by
    /// `record` so a dropped live pair can raise `floor_seq`.
    entries: LruCache<PairKey, NcEntry>,
    capacity: usize,
    /// Nonces with a lower issue sequence are accepted only for pairs still
    /// in `entries` — raised when a live pair had to be dropped.
    floor_seq: u64,
    next_seq: u64,
    latest_issue_time: u64,
}

/// What a Digest `Authorization` header amounts to, before any `nc` is
/// recorded.
enum DigestCheck {
    /// Correct response on a live nonce.
    Accept {
        key: PairKey,
        stamp: NonceStamp,
        nc: u32,
    },
    /// Correct response, but the nonce is past its lifetime or its pair was
    /// dropped from the table.
    Stale,
    /// Anything else.
    Reject,
}

fn pair_key(nonce: &str, cnonce: &str) -> PairKey {
    let mut hash = Sha256::new();
    hash.update(nonce.as_bytes());
    hash.update(cnonce.as_bytes());
    hash.finalize().into()
}

impl DigestNonces {
    fn new(limits: DigestLimits) -> crate::Result<Self> {
        Self::from_source(limits, |bytes| {
            getrandom::fill(bytes).map_err(|_| crate::Error::RandomSource)
        })
    }

    /// A table whose nonce-signing secret `fill` writes; a failing source is the typed error,
    /// never a fixed or partial secret.
    fn from_source(
        limits: DigestLimits,
        fill: impl FnOnce(&mut [u8]) -> crate::Result<()>,
    ) -> crate::Result<Self> {
        let mut secret = [0u8; NONCE_SECRET_LEN];
        fill(&mut secret)?;
        Ok(DigestNonces {
            secret,
            lifetime_secs: limits.nonce_lifetime.as_secs(),
            seen: Mutex::new(NcTable {
                entries: LruCache::unbounded(),
                capacity: limits.nc_capacity.max(1),
                floor_seq: 0,
                next_seq: 0,
                latest_issue_time: 0,
            }),
        })
    }

    fn table(&self) -> std::sync::MutexGuard<'_, NcTable> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `clock_secs`, clamped so it never runs behind a nonce already issued.
    fn now(&self, clock_secs: u64) -> u64 {
        clock_secs.max(self.table().latest_issue_time)
    }

    fn mac(&self, signed: &[u8]) -> Hmac<Sha256> {
        // Infallible keying: HMAC (RFC 2104 §2) zero-pads a key shorter than
        // the hash block to the block size, so a fixed-size block key built
        // here is exactly equivalent to `new_from_slice(&self.secret)`
        // without its (never-taken) error arm.
        let mut block = Key::<Hmac<Sha256>>::default();
        block[..NONCE_SECRET_LEN].copy_from_slice(&self.secret);
        let mut mac = <Hmac<Sha256> as KeyInit>::new(&block);
        mac.update(signed);
        mac
    }

    /// A fresh nonce issued now (`clock_secs`, clamped as in [`Self::now`]).
    fn issue(&self, clock_secs: u64) -> String {
        let (time, seq) = {
            let mut table = self.table();
            let time = clock_secs.max(table.latest_issue_time);
            table.latest_issue_time = time;
            let seq = table.next_seq;
            table.next_seq = seq.wrapping_add(1);
            (time, seq)
        };
        let mut raw = [0u8; NONCE_LEN];
        raw[..NONCE_TIME_LEN].copy_from_slice(&time.to_be_bytes());
        raw[NONCE_TIME_LEN..NONCE_TIME_LEN + NONCE_SEQ_LEN].copy_from_slice(&seq.to_be_bytes());
        let tag = self
            .mac(&raw[..NONCE_TIME_LEN + NONCE_SEQ_LEN])
            .finalize()
            .into_bytes();
        raw[NONCE_TIME_LEN + NONCE_SEQ_LEN..].copy_from_slice(&tag);
        broadcast_common::hex::hex_encode(&raw)
    }

    /// The issue stamp of `nonce` if this verifier minted it, else `None`.
    fn issued_at(&self, nonce: &str) -> Option<NonceStamp> {
        let raw = unhex::<NONCE_LEN>(nonce)?;
        let (signed, tag) = raw.split_at(NONCE_TIME_LEN + NONCE_SEQ_LEN);
        self.mac(signed).verify_slice(tag).ok()?;
        let mut time = [0u8; NONCE_TIME_LEN];
        time.copy_from_slice(&raw[..NONCE_TIME_LEN]);
        let mut seq = [0u8; NONCE_SEQ_LEN];
        seq.copy_from_slice(&raw[NONCE_TIME_LEN..NONCE_TIME_LEN + NONCE_SEQ_LEN]);
        Some(NonceStamp {
            time: u64::from_be_bytes(time),
            seq: u64::from_be_bytes(seq),
        })
    }

    fn is_expired(&self, issued: u64, now_secs: u64) -> bool {
        now_secs.saturating_sub(issued) >= self.lifetime_secs
    }

    /// Records `nc` for `key`; `false` when it was already seen, falls below
    /// the window, or the pair can no longer be tracked.
    fn record(&self, key: PairKey, stamp: NonceStamp, nc: u32, now_secs: u64) -> bool {
        let mut guard = self.table();
        let table = &mut *guard;
        // `peek_mut` does not touch the use order: a rejected replay must not
        // refresh the pair, only a successful accept does.
        if let Some(entry) = table.entries.peek_mut(&key) {
            if !entry.accept(nc) {
                return false;
            }
            table.entries.promote(&key);
            return true;
        }
        while table.entries.len() >= table.capacity {
            let Some((_, dropped)) = table.entries.pop_lru() else {
                break;
            };
            if !self.is_expired(dropped.stamp.time, now_secs) {
                table.floor_seq = table.floor_seq.max(dropped.stamp.seq.saturating_add(1));
            }
        }
        if stamp.seq < table.floor_seq {
            return false;
        }
        table.entries.put(
            key,
            NcEntry {
                stamp,
                highest: nc,
                window: 0,
            },
        );
        true
    }

    /// Whether an untracked pair under a nonce with `stamp` would be refused
    /// because a live pair issued no earlier was dropped.
    fn below_floor(&self, key: &PairKey, stamp: NonceStamp) -> bool {
        let table = self.table();
        stamp.seq < table.floor_seq && !table.entries.contains(key)
    }
}

pub(crate) fn unix_secs(t: jiff::Timestamp) -> u64 {
    u64::try_from(t.as_second()).unwrap_or(0)
}

fn clock_secs(clock: &Clock) -> u64 {
    unix_secs(clock())
}

impl Verifier {
    /// Builds a verifier for `credentials`, using `realm` for the
    /// `WWW-Authenticate` challenge (Basic/Digest only — RFC 6750 Bearer has
    /// no realm parameter in this crate's minimal challenge, see
    /// [`Self::challenge`]).
    ///
    /// `Credentials::Digest` needs the caller's nonce limits: build it with
    /// [`Self::digest`] (see the module docs' nonce handling).
    ///
    /// # Errors
    ///
    /// [`crate::Error::DigestLimitsRequired`] for `Credentials::Digest` and `Credentials::Password`.
    pub fn new(credentials: Credentials, realm: impl Into<String>) -> crate::Result<Self> {
        // Stored in the form it is rendered in, so the realm a client echoes
        // back (and hashes into HA1) is the realm the server compares.
        let realm = sanitize_realm(&realm.into());
        // `Credentials` wipes its secrets on drop, so the secrets are moved
        // out with `mem::take` (leaving empty strings behind) rather than by
        // destructuring.
        let mut credentials = credentials;
        let scheme = match &mut credentials {
            Credentials::Basic { username, password } => VerifierScheme::Basic {
                username: core::mem::take(username),
                password: core::mem::take(password),
                realm,
            },
            Credentials::Digest { .. } | Credentials::Password { .. } => {
                return Err(crate::Error::DigestLimitsRequired);
            }
            Credentials::Bearer { token } => VerifierScheme::Bearer {
                token: core::mem::take(token),
            },
        };
        Ok(Verifier { scheme })
    }

    /// Builds a Digest verifier for `username`/`password` and `realm`, with the
    /// nonce lifetime and replay-table size the caller chose (see
    /// [`DigestLimits`]). A random nonce-signing secret is generated now.
    ///
    /// # Errors
    ///
    /// [`crate::Error::RandomSource`] when the OS random source is unavailable;
    /// no verifier is built with a predictable secret.
    pub fn digest(
        username: impl Into<String>,
        password: impl Into<String>,
        realm: impl Into<String>,
        limits: DigestLimits,
        clock: impl Fn() -> jiff::Timestamp + Send + Sync + 'static,
    ) -> crate::Result<Self> {
        Ok(Verifier {
            scheme: VerifierScheme::Digest {
                username: username.into(),
                password: password.into(),
                realm: sanitize_realm(&realm.into()),
                nonces: DigestNonces::new(limits)?,
                clock: Box::new(clock),
            },
        })
    }

    /// Builds a verifier for the reverse-proxy forwarded-auth scheme (see the
    /// module docs' trust assumption — read it before using this).
    ///
    /// `user_header` (conventionally `X-Forwarded-User`) is the header whose
    /// presence (non-empty) [`Self::verify`] treats as "the proxy already
    /// authenticated this caller", and only when the transport peer
    /// (`ctx.peer_addr`, IPv4-mapped addresses canonicalised) lies in
    /// `trusted_proxies`. A request with no peer address, or from a peer
    /// outside the list, is `Unauthorized`: any other peer could set the
    /// header itself. An empty list trusts no peer. `forwarded_for_header`
    /// (conventionally `Some("X-Forwarded-For".to_string())`), if configured,
    /// is read back by [`Self::forwarded_for`] for observability only — this
    /// crate makes no trust decision based on it.
    pub fn forwarded_from(
        user_header: impl Into<String>,
        forwarded_for_header: Option<String>,
        trusted_proxies: Vec<TrustedProxy>,
    ) -> Self {
        Verifier {
            scheme: VerifierScheme::Forwarded {
                user_header: user_header.into(),
                forwarded_for_header,
                trusted_proxies,
            },
        }
    }

    /// Builds a verifier for the HMAC signed-URL scheme (issue #747) —
    /// see [`crate::signed_url`] for the wire form, canonical string, and
    /// rejection semantics.
    pub fn signed_url(
        keys: SignedUrlKeySet,
        clock: impl Fn() -> jiff::Timestamp + Send + Sync + 'static,
    ) -> Self {
        Verifier {
            scheme: VerifierScheme::SignedUrl {
                keys,
                clock: Box::new(clock),
            },
        }
    }

    /// The `WWW-Authenticate` header value to send on a `401` in response to
    /// a missing/failed [`Self::verify`] call.
    ///
    /// `Forwarded` (built via [`Self::forwarded_from`]) has no real RFC 7235
    /// challenge (a direct client cannot answer it — see the module docs);
    /// this just names the scheme for diagnostics.
    ///
    /// For Digest every call issues a fresh nonce; prefer
    /// [`Self::challenge_for`] when the rejected request is at hand, so an
    /// expired nonce is flagged `stale=true`.
    pub fn challenge(&self) -> String {
        self.render_challenge(false)
    }

    /// Like [`Self::challenge`], but for the request that [`Self::verify`]
    /// just rejected: when that request answered a Digest challenge
    /// correctly and only its nonce had expired, the new challenge carries
    /// `stale=true` (RFC 7616 §3.3) so the client retries without
    /// re-prompting for credentials. Identical to [`Self::challenge`] for
    /// every other scheme and outcome.
    pub fn challenge_for(&self, ctx: &RequestContext<'_>) -> String {
        let stale = match &self.scheme {
            VerifierScheme::Digest {
                username,
                password,
                realm,
                nonces,
                clock,
            } => ctx.header("authorization").is_some_and(|header| {
                matches!(
                    check_digest(
                        header,
                        username,
                        password,
                        realm,
                        nonces,
                        ctx,
                        nonces.now(clock_secs(clock)),
                    ),
                    DigestCheck::Stale
                )
            }),
            _ => false,
        };
        self.render_challenge(stale)
    }

    fn render_challenge(&self, stale: bool) -> String {
        match &self.scheme {
            VerifierScheme::Basic { realm, .. } => format!("Basic realm={}", quoted(realm)),
            VerifierScheme::Digest {
                realm,
                nonces,
                clock,
                ..
            } => {
                let nonce = nonces.issue(clock_secs(clock));
                let stale = if stale { ", stale=true" } else { "" };
                format!(
                    "Digest realm={}, nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5{stale}",
                    quoted(realm)
                )
            }
            VerifierScheme::Bearer { .. } => "Bearer".to_string(),
            VerifierScheme::Forwarded { .. } => "Forwarded".to_string(),
            VerifierScheme::SignedUrl { .. } => "SignedUrl".to_string(),
        }
    }

    /// Verifies an incoming request against this verifier's configured
    /// scheme.
    ///
    /// Basic/Digest/Bearer read `ctx`'s `Authorization` header
    /// ([`RequestContext::header`], case-insensitive) — missing entirely is
    /// `Unauthorized`, same as before this took a full [`RequestContext`].
    /// `ctx.method` feeds Digest's `HA2` directly; `ctx.uri` is the request
    /// URI the client's claimed `uri` field is matched against (RFC 7616
    /// §3.4.1's SHOULD, accepting either origin-form or absolute-form —
    /// unused for Basic/Bearer.
    /// Forwarded reads `ctx`'s configured user header instead — see the
    /// module docs. SignedUrl reads `ctx.uri`'s own query string (`exp`/
    /// `kid`/`sig`\[/`ip`\]) instead of any header at all, and `ctx.peer_addr`
    /// when the token is IP-scoped — see [`crate::signed_url`].
    ///
    /// A `Digest` `Authorization` header with a pathological parameter count
    /// is rejected outright (see `MAX_DIGEST_FIELDS`) — this bounds
    /// the per-request allocation cost, but is not a substitute for a
    /// transport-level cap on header size, which callers should also enforce.
    pub fn verify(&self, ctx: &RequestContext<'_>) -> AuthResult {
        let reads_authorization = matches!(
            self.scheme,
            VerifierScheme::Basic { .. }
                | VerifierScheme::Digest { .. }
                | VerifierScheme::Bearer { .. }
        );
        if reads_authorization && ctx.header_count("authorization") > 1 {
            return AuthResult::BadRequest;
        }
        let ok = match &self.scheme {
            VerifierScheme::Basic {
                username, password, ..
            } => ctx
                .header("authorization")
                .is_some_and(|header| verify_basic(header, username, password)),
            VerifierScheme::Bearer { token } => ctx
                .header("authorization")
                .is_some_and(|header| verify_bearer(header, token)),
            VerifierScheme::Digest {
                username,
                password,
                realm,
                nonces,
                clock,
            } => ctx.header("authorization").is_some_and(|header| {
                let now = nonces.now(clock_secs(clock));
                match check_digest(header, username, password, realm, nonces, ctx, now) {
                    DigestCheck::Accept { key, stamp, nc } => nonces.record(key, stamp, nc, now),
                    DigestCheck::Stale | DigestCheck::Reject => false,
                }
            }),
            VerifierScheme::Forwarded {
                user_header,
                trusted_proxies,
                ..
            } => verify_forwarded(ctx, user_header, trusted_proxies),
            VerifierScheme::SignedUrl { keys, clock } => {
                signed_url::verify(ctx, keys, clock_secs(clock))
            }
        };
        if ok {
            AuthResult::Ok
        } else {
            AuthResult::Unauthorized
        }
    }

    /// Who sent a request that [`Self::verify`] has just accepted: the
    /// configured username (Basic, Digest), or the one a trusted proxy names
    /// (Forwarded). `None` for the schemes that name nobody, where everyone
    /// with the token or the signed URL is the same to the server.
    ///
    /// It says nothing about a request that was not accepted.
    pub fn user(&self, ctx: &RequestContext<'_>) -> Option<String> {
        match &self.scheme {
            VerifierScheme::Basic { username, .. } | VerifierScheme::Digest { username, .. } => {
                Some(username.clone())
            }
            VerifierScheme::Forwarded { user_header, .. } => {
                ctx.header(user_header).map(|user| user.trim().to_string())
            }
            VerifierScheme::Bearer { .. } | VerifierScheme::SignedUrl { .. } => None,
        }
    }

    /// For a [`Self::forwarded_from`] verifier with a configured
    /// `forwarded_for_header`, returns that header's value from `ctx` — for
    /// tracing/observability only; this crate makes no trust decision with
    /// it (the module docs' trust assumption is what actually matters).
    /// `None` for any other verifier, or when no such header is
    /// configured/present in `ctx`.
    pub fn forwarded_for<'a>(&self, ctx: &RequestContext<'a>) -> Option<&'a str> {
        match &self.scheme {
            VerifierScheme::Forwarded {
                forwarded_for_header: Some(header_name),
                ..
            } => ctx.header(header_name),
            _ => None,
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): every scheme carries a
/// secret (`password`/`token`) that must never render verbatim.
impl core::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let scheme = match &self.scheme {
            VerifierScheme::Basic { .. } => "Basic",
            VerifierScheme::Digest { .. } => "Digest",
            VerifierScheme::Bearer { .. } => "Bearer",
            VerifierScheme::Forwarded { .. } => "Forwarded",
            VerifierScheme::SignedUrl { .. } => "SignedUrl",
        };
        f.debug_struct("Verifier")
            .field("scheme", &scheme)
            .finish_non_exhaustive()
    }
}

/// A realm as it can appear in a header: ASCII control characters other than
/// HTAB (CR, LF, NUL, ...) cannot appear in a header value and are dropped
/// rather than letting a realm split the response. HTAB is legal `qdtext`
/// (RFC 9110 §5.6.4) and is kept. Applied once, when the [`Verifier`] is built.
fn sanitize_realm(realm: &str) -> String {
    realm
        .chars()
        .filter(|c| !c.is_ascii_control() || *c == '\t')
        .collect()
}

/// RFC 9110 §5.6.4 `quoted-string`: `"` and `\` become quoted-pairs.
///
/// Rendering a `WWW-Authenticate` challenge stays a formatter here because no
/// crate in the workspace can produce one (`http_auth::ChallengeRef`
/// implements only `Debug`; escalation E1). `tests/it/challenge_render.rs` parses
/// every rendering back with `http-auth`'s `ChallengeParser`.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + QUOTED_STRING_DELIMITERS);
    out.push('"');
    for c in value
        .chars()
        .filter(|c| !c.is_ascii_control() || *c == '\t')
    {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// RFC 8187 §3.2.1 `value-chars` syntax: `pct-encoded` or `attr-char`.
fn is_ext_value_syntax(value: &str) -> bool {
    let b = value.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                if !(i + PCT_SECOND_DIGIT_OFFSET < b.len()
                    && b[i + 1].is_ascii_hexdigit()
                    && b[i + PCT_SECOND_DIGIT_OFFSET].is_ascii_hexdigit())
                {
                    return false;
                }
                i += PCT_ENCODED_LEN;
            }
            c if c.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&c) => i += 1,
            _ => return false,
        }
    }
    true
}

/// RFC 7616 §3.4.4: `username*` is an RFC 8187 ext-value
/// (`charset "'" [language] "'" value-chars`). Only `UTF-8` is accepted;
/// syntax and UTF-8 validity are enforced, never "lossy" (`percent_decode_str`
/// alone passes a malformed `%zz` through as literal text).
fn decode_ext_value(v: &str) -> Option<String> {
    let (charset, rest) = v.split_once('\'')?;
    let (_language, value) = rest.split_once('\'')?;
    if !charset.eq_ignore_ascii_case("UTF-8") || !is_ext_value_syntax(value) {
        return None;
    }
    percent_decode_str(value)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
}

/// RFC 7235 `credentials` for the Digest scheme are an `auth-param` list — the
/// same grammar `http-auth` parses for challenges — so its parser reads them
/// (verified against the RFC 7616 §3.9.1 examples in
/// `tests/it/http_auth_rfc7616.rs`). Names are lower-cased (RFC 7235 §2.1),
/// quoted-pairs are unescaped, and anything ambiguous is refused: more than one
/// challenge, a scheme other than `Digest`, a repeated parameter, or more than
/// [`MAX_DIGEST_FIELDS`] parameters.
fn parse_digest_fields(header: &str) -> Option<HashMap<String, String>> {
    let mut parser = ChallengeParser::new(header);
    let challenge: ChallengeRef<'_> = parser.next()?.ok()?;
    if parser.next().is_some()
        || !challenge.scheme.eq_ignore_ascii_case("Digest")
        || challenge.params.len() > MAX_DIGEST_FIELDS
    {
        return None;
    }
    let mut fields = HashMap::with_capacity(challenge.params.len());
    for (name, value) in &challenge.params {
        if fields
            .insert(name.to_ascii_lowercase(), value.to_unescaped())
            .is_some()
        {
            return None;
        }
    }
    Some(fields)
}

/// Typed read of an `Authorization` header value for one token68 scheme
/// (`Basic` or `Bearer`; `http-auth`'s parser cannot read token68). `headers`
/// matches the scheme case-insensitively and tolerates extra spaces.
fn decode<C: HeaderCredentials>(header: &str) -> Option<Authorization<C>> {
    let value = HeaderValue::from_str(header).ok()?;
    Authorization::<C>::decode(&mut std::iter::once(&value)).ok()
}

/// RFC 7617 §2: decode the base64 payload and compare, in constant time,
/// against `username`/`password`. The user-id/password split is at the FIRST
/// `:` (RFC 7617 §2: a user-id cannot contain one), so a configured username
/// containing `:` cannot match.
fn verify_basic(header: &str, username: &str, password: &str) -> bool {
    let Some(auth) = decode::<Basic>(header) else {
        return false;
    };
    // Both compared unconditionally: no short-circuit on the user-id.
    let user_ok = constant_time_eq(auth.username().as_bytes(), username.as_bytes());
    let pass_ok = constant_time_eq(auth.password().as_bytes(), password.as_bytes());
    user_ok & pass_ok
}

/// RFC 6750 §2.1: compare the bearer token, in constant time. A blank
/// (empty or whitespace-only) configured token never verifies.
fn verify_bearer(header: &str, token: &str) -> bool {
    if token.trim().is_empty() {
        return false;
    }
    let Some(auth) = decode::<Bearer>(header) else {
        return false;
    };
    constant_time_eq(auth.token().trim().as_bytes(), token.trim().as_bytes())
}

/// A real Digest `Authorization` response (RFC 7616 §3.4.1) carries under 15
/// `key=value` fields (`username`, `realm`, `nonce`, `uri`, `response`,
/// `algorithm`, `cnonce`, `opaque`, `qop`, `nc`, plus a couple of optional
/// extensions). Capping well above that bounds [`verify_digest`]'s
/// `HashMap` allocation against a request carrying a pathologically large
/// `Authorization` header (a huge field count forcing a huge per-request
/// map) without rejecting any legitimate client.
const MAX_DIGEST_FIELDS: usize = 64;

/// RFC 7616 §3.4.1: parse the `Digest` `Authorization` header's
/// `key=value`/`key="value"` fields, check the nonce was minted by `nonces`,
/// independently recompute the expected `response`, and compare in constant
/// time — `qop=auth`/`algorithm=MD5` only (the one shape every client in this
/// workspace answers). Records nothing; the caller records an accepted `nc`.
///
/// `HA2` is computed over the client's own claimed `uri` field (the
/// `digest-uri-value` RFC 7616 §3.4.1 defines HA2 over) — not `request_uri` —
/// since that is what the client actually hashed into its `response`. The
/// client's claimed `uri` is separately checked against `request_uri` (RFC
/// 7616 §3.4.1's SHOULD) via [`digest_uri_matches`], which accepts either
/// legal RFC 7230 request-target representation of the same target
/// (origin-form or absolute-form) while still rejecting a genuinely
/// different `uri`.
///
/// Rejects outright a header carrying more than [`MAX_DIGEST_FIELDS`]
/// parameters — see that constant's docs. The parser still allocates one
/// entry per parameter, bounded by the header size the transport already caps.
fn check_digest(
    header: &str,
    username: &str,
    password: &str,
    realm: &str,
    nonces: &DigestNonces,
    ctx: &RequestContext<'_>,
    now_secs: u64,
) -> DigestCheck {
    let Some(fields) = parse_digest_fields(header) else {
        return DigestCheck::Reject;
    };
    let get = |k: &str| fields.get(k).map(String::as_str).unwrap_or_default();

    if get("userhash").eq_ignore_ascii_case("true") {
        return DigestCheck::Reject;
    }
    let client_user = match (fields.get("username"), fields.get("username*")) {
        (Some(_), Some(_)) => return DigestCheck::Reject, // RFC 7616 §3.4.4
        (Some(u), None) => u.clone(),
        (None, Some(ext)) => match decode_ext_value(ext) {
            Some(u) => u,
            None => return DigestCheck::Reject,
        },
        (None, None) => return DigestCheck::Reject,
    };
    if client_user != username || get("realm") != realm {
        return DigestCheck::Reject;
    }
    let nonce = get("nonce");
    let Some(stamp) = nonces.issued_at(nonce) else {
        return DigestCheck::Reject;
    };
    let client_uri = get("uri");
    if !digest_uri_matches(client_uri, ctx.uri, ctx.header("host")) {
        return DigestCheck::Reject;
    }
    let nc_text = get("nc");
    let cnonce = get("cnonce");
    let qop = get("qop");
    let client_response = get("response");
    if cnonce.is_empty() || client_response.is_empty() {
        return DigestCheck::Reject;
    }
    // This module doc / the rendered challenge only ever offer `qop="auth"`,
    // `algorithm=MD5` (see the module-level "Verification per scheme" doc) —
    // reject anything else outright rather than silently hashing whatever
    // the client sent through the qop=auth formula below (RFC 7616 §3.4.1
    // also defines `qop=auth-int` and `algorithm=*-sess` variants, which use
    // a *different* HA1/HA2 construction this crate does not implement).
    // `algorithm` defaults to `MD5` when absent (RFC 7616 §3.3).
    if qop != "auth" {
        return DigestCheck::Reject;
    }
    let algorithm = get("algorithm");
    if !algorithm.is_empty() && !algorithm.eq_ignore_ascii_case("MD5") {
        return DigestCheck::Reject;
    }
    let Some(nc) = parse_nc(nc_text) else {
        return DigestCheck::Reject;
    };

    let ha1 = md5_hex(format!("{username}:{realm}:{password}"));
    let ha2 = md5_hex(format!("{}:{client_uri}", ctx.method));
    let expected_response = md5_hex(format!("{ha1}:{nonce}:{nc_text}:{cnonce}:{qop}:{ha2}"));
    if !constant_time_eq(expected_response.as_bytes(), client_response.as_bytes()) {
        return DigestCheck::Reject;
    }
    let key = pair_key(nonce, cnonce);
    if nonces.is_expired(stamp.time, now_secs) || nonces.below_floor(&key, stamp) {
        return DigestCheck::Stale;
    }
    DigestCheck::Accept { key, stamp, nc }
}

/// RFC 7616 §3.4: `nc` is exactly eight hex digits.
fn parse_nc(nc: &str) -> Option<u32> {
    if nc.len() != NC_HEX_LEN || !nc.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(nc, HEX_RADIX).ok()
}

/// RFC 7616 §3.4.1's SHOULD-check: does the client's claimed Digest `uri`
/// field refer to the same request-target as `request_uri` (the actual
/// request the server is verifying against)?
///
/// RFC 7230 §5.3 permits a request-target in either **origin-form**
/// (`/path[?query]`) or **absolute-form** (`scheme://authority/path[?query]`)
/// — a legitimate client may hash either, and `request_uri` here is always
/// whatever form the caller's own request line/context uses (in this
/// workspace, always origin-form for HTTP). This accepts:
/// - `client_uri == request_uri` verbatim (the origin-form case), or
/// - `client_uri` in absolute-form that `url::Url` parses, that is ALREADY in
///   the parser's normalised spelling (`Url::as_str() == client_uri`: no
///   dot-segments, no upper-case scheme/host, no default port, a root `/`),
///   and whose path+query+fragment (`Position::BeforePath..`) is
///   byte-identical to `request_uri`, and whose authority is the request's
///   `Host` (`host`; RFC 7616 §3.4 `uri` is the effective request URI, whose
///   authority is the `Host` field, RFC 9110 §7.2). With no `Host` an
///   absolute-form `uri` is refused, so a response computed for another
///   origin cannot be replayed here.
///
/// Anything else is rejected. The normalised-spelling requirement is the
/// substitution guard: `Url::parse` removes `.`/`..` segments (also when
/// percent-encoded), so a naive "parse, then compare" would authorise `/b`
/// for a response hashed over `http://h/a/../b`. This is not a prefix/suffix
/// check either: a `client_uri` that merely contains or is suffixed by
/// `request_uri` (or vice versa) does NOT match.
fn digest_uri_matches(client_uri: &str, request_uri: &str, host: Option<&str>) -> bool {
    if client_uri == request_uri {
        return true;
    }
    let Ok(parsed) = Url::parse(client_uri) else {
        return false;
    };
    parsed.as_str() == client_uri
        && &parsed[Position::BeforePath..] == request_uri
        && host.is_some_and(|host| authority_is_host(&parsed, host))
}

fn authority_is_host(parsed: &Url, host: &str) -> bool {
    let Ok(from_host) = Url::parse(&format!("{}://{host}", parsed.scheme())) else {
        return false;
    };
    matches!(from_host.path(), "" | "/")
        && from_host.query().is_none()
        && from_host.fragment().is_none()
        && from_host[Position::BeforeHost..Position::AfterPort]
            == parsed[Position::BeforeHost..Position::AfterPort]
}

/// Reverse-proxy forwarded-auth (see the module docs): authenticated iff
/// `user_header` is present in `ctx` and non-empty (after trimming) — the
/// proxy having already verified the caller's identity. No credential/secret
/// is compared here, so no constant-time comparison is needed.
fn verify_forwarded(
    ctx: &RequestContext<'_>,
    user_header: &str,
    trusted_proxies: &[TrustedProxy],
) -> bool {
    let peer_trusted = ctx
        .peer_addr
        .is_some_and(|peer| trusted_proxies.iter().any(|net| net.contains(peer.ip())));
    peer_trusted
        && ctx
            .header(user_header)
            .is_some_and(|v| !v.trim().is_empty())
}

/// Lowercase-hex MD5 digest of `input`.
fn md5_hex(input: String) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    broadcast_common::hex::hex_encode(&hasher.finalize())
}

/// Decodes exactly `N` bytes of hex, or `None`.
fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    broadcast_common::hex::hex_decode_into(text, &mut out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    const TEST_DIGEST: DigestLimits = DigestLimits {
        nonce_lifetime: Duration::from_secs(3600),
        nc_capacity: 65_536,
    };

    use super::*;
    use crate::{Credentials, RequestContext, respond};

    const REALM: &str = "cameras";
    const PROXY_PEER: &str = "127.0.0.1:1";

    /// Eviction order is least-recently-USED, not least-recently-inserted:
    /// touching an old pair must protect it.
    #[test]
    fn recently_used_pair_survives_eviction() {
        let nonces = DigestNonces::new(DigestLimits {
            nc_capacity: 2,
            ..TEST_DIGEST
        })
        .expect("OS random source");
        let stamp = |seq| NonceStamp { time: 100, seq };
        let (a, b, c) = (
            pair_key("n1", "c"),
            pair_key("n2", "c"),
            pair_key("n3", "c"),
        );
        assert!(nonces.record(a, stamp(1), 1, 100));
        assert!(nonces.record(b, stamp(2), 1, 100));
        // Use `a` again (nc 2), making `b` the least recently used.
        assert!(nonces.record(a, stamp(1), 2, 100));
        // Inserting `c` evicts `b`, not `a`.
        assert!(nonces.record(c, stamp(3), 1, 100));
        assert!(
            !nonces.record(a, stamp(1), 2, 100),
            "a still tracked: nc 2 is a replay"
        );
        assert_eq!(nonces.table().entries.len(), 2);
        // `b` was evicted while still live, so its issue sequence is now below
        // the anti-replay floor and the pair cannot be re-admitted.
        assert!(!nonces.record(b, stamp(2), 1, 100));
    }

    #[test]
    fn nonce_is_96_lowercase_hex_and_round_trips() {
        let nonces = DigestNonces::new(TEST_DIGEST).expect("OS random source");
        let nonce = nonces.issue(1_000);
        assert_eq!(nonce.len(), NONCE_LEN * 2);
        assert!(
            nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let stamp = nonces.issued_at(&nonce).expect("our own nonce verifies");
        assert_eq!(stamp.time, 1_000);
        assert!(
            nonces.issued_at(&nonce.to_uppercase()).is_some(),
            "hex is case-insensitive on read"
        );
        assert!(nonces.issued_at(&nonce[..nonce.len() - 2]).is_none());
        assert!(
            nonces
                .issued_at(&format!("{}zz", &nonce[..nonce.len() - 2]))
                .is_none()
        );
    }

    /// The infallible block-key construction in `DigestNonces::mac` must be
    /// byte-identical to the variable-length `new_from_slice` keying it
    /// replaced (RFC 2104 zero-pads a short key to the block size), so
    /// nonces issued before and after the change verify against each other.
    #[test]
    fn nonce_mac_matches_variable_length_keying() {
        let nonces = DigestNonces::new(TEST_DIGEST).expect("OS random source");
        let signed = b"issue-time||issue-seq";
        let reference = {
            let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&nonces.secret).unwrap();
            m.update(signed);
            m.finalize().into_bytes()
        };
        assert_eq!(nonces.mac(signed).finalize().into_bytes(), reference);
    }

    /// Test helper: builds a [`RequestContext`] carrying `authorization` (if
    /// any) as the `Authorization` header, then verifies it — stands in for
    /// the pre-#663-extensibility-wave-1 `Verifier::verify(Option<&str>,
    /// &str, &str)` signature so the tests below read the same as before.
    fn verify_auth(
        v: &Verifier,
        authorization: Option<&str>,
        method: &str,
        uri: &str,
    ) -> AuthResult {
        let auth_header = authorization.map(|h| [("authorization", h)]);
        let headers: &[(&str, &str)] = match &auth_header {
            Some(arr) => arr,
            None => &[],
        };
        let ctx = RequestContext::new(method, uri).with_headers(headers);
        v.verify(&ctx)
    }

    fn verify_auth_with_host(
        v: &Verifier,
        authorization: &str,
        uri: &str,
        host: &str,
    ) -> AuthResult {
        let headers = [("authorization", authorization), ("host", host)];
        v.verify(&RequestContext::new("GET", uri).with_headers(&headers))
    }

    // --- challenge() shape ---

    #[test]
    fn basic_challenge_names_the_realm() {
        let v = Verifier::new(
            Credentials::Basic {
                username: "admin".into(),
                password: "12345".into(),
            },
            REALM,
        )
        .expect("OS random source");
        assert_eq!(v.challenge(), "Basic realm=\"cameras\"");
    }

    #[test]
    fn digest_challenge_carries_realm_nonce_qop_algorithm() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let challenge = v.challenge();
        assert!(challenge.starts_with("Digest "), "got: {challenge}");
        for needle in [
            "realm=\"cameras\"",
            "nonce=",
            "qop=\"auth\"",
            "algorithm=MD5",
        ] {
            assert!(
                challenge.contains(needle),
                "missing {needle} in {challenge}"
            );
        }
    }

    #[test]
    fn bearer_challenge_is_bare_scheme_name() {
        let v = Verifier::new(Credentials::bearer("tok"), REALM).expect("OS random source");
        assert_eq!(v.challenge(), "Bearer");
    }

    #[test]
    fn digest_challenges_issue_distinct_nonces() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        assert_ne!(v.challenge(), v.challenge());
    }

    // --- round trip: a client's respond() to challenge() must verify() Ok ---

    #[test]
    fn basic_respond_to_challenge_verifies_ok() {
        let v = Verifier::new(
            Credentials::Basic {
                username: "admin".into(),
                password: "12345".into(),
            },
            REALM,
        )
        .expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream"),
            AuthResult::Ok
        );
    }

    #[test]
    fn digest_respond_to_challenge_verifies_ok() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/live");
        let header = respond(&v.challenge(), &ctx, Credentials::new("admin", "12345")).unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "DESCRIBE", "rtsp://cam/live"),
            AuthResult::Ok
        );
    }

    #[test]
    fn bearer_respond_to_challenge_verifies_ok() {
        let v = Verifier::new(Credentials::bearer("mytoken123"), REALM).expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::bearer("mytoken123"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream"),
            AuthResult::Ok
        );
    }

    // --- wrong credentials -> Unauthorized (must BITE) ---

    #[test]
    fn basic_wrong_password_is_unauthorized() {
        let v = Verifier::new(
            Credentials::Basic {
                username: "admin".into(),
                password: "12345".into(),
            },
            REALM,
        )
        .expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::new("admin", "WRONG"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream"),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn digest_wrong_password_is_unauthorized() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/live");
        let header = respond(&v.challenge(), &ctx, Credentials::new("admin", "WRONG")).unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "DESCRIBE", "rtsp://cam/live"),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn digest_mismatched_request_uri_is_unauthorized() {
        // A digest response computed for one URI must not verify against a
        // different URI the caller passes to `verify` (RFC 7616 SHOULD-check
        // that the header's `uri` matches the actual request).
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let ctx = RequestContext::new("DESCRIBE", "rtsp://cam/live");
        let header = respond(&v.challenge(), &ctx, Credentials::new("admin", "12345")).unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "DESCRIBE", "rtsp://cam/OTHER"),
            AuthResult::Unauthorized
        );
    }

    /// RFC 7230 §5.3.2: a client may legally answer a Digest challenge using
    /// the absolute-form request-target instead of origin-form — e.g.
    /// multimux's outbound HTTP client (`source::http_auth::authenticated_get`,
    /// issue #724) sends the absolute URL as `uri`. The server here only ever
    /// sees the request's path (origin-form) as its own request `uri`; RFC
    /// 7616 §3.4.1 permits this because HA2 is computed over the CLIENT's
    /// claimed `uri`, and the SHOULD uri-match ([`digest_uri_matches`])
    /// accepts either representation of the same target. Built via the real
    /// `respond()` round-trip (not a rigged expected string) so this exercises
    /// the true client computation.
    #[test]
    fn digest_accepts_absolute_form_client_uri_matching_request_path() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let client_ctx = RequestContext::new("GET", "http://cam.local/stream/media.m3u8");
        let header = respond(
            &v.challenge(),
            &client_ctx,
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        assert!(
            header.contains("uri=\"http://cam.local/stream/media.m3u8\""),
            "expected the client to hash the absolute-form uri, got: {header}"
        );
        assert_eq!(
            verify_auth_with_host(&v, &header, "/stream/media.m3u8", "cam.local"),
            AuthResult::Ok
        );
        assert_eq!(
            verify_auth_with_host(&v, &header, "/stream/media.m3u8", "other-host.example"),
            AuthResult::Unauthorized
        );
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream/media.m3u8"),
            AuthResult::Unauthorized
        );
    }

    /// Regression/mutation guard: an absolute-form `uri` whose PATH is
    /// genuinely different from the request must still be rejected — the
    /// SHOULD uri-match is a real substitution guard, not a rubber stamp for
    /// any absolute-form uri. Note this also exercises the response-mismatch
    /// path independently of the match check: because HA2 is computed over
    /// the client's own claimed uri, the client here computes a
    /// self-consistent (but wrong-target) response, so a neutered
    /// `digest_uri_matches` (hardcoded `true`) would let this wrongly verify
    /// — this test must fail if that guard is ever dropped.
    #[test]
    fn digest_rejects_absolute_form_uri_with_wrong_path() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let client_ctx = RequestContext::new("GET", "http://cam.local/other/path");
        let header = respond(
            &v.challenge(),
            &client_ctx,
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream/media.m3u8"),
            AuthResult::Unauthorized
        );
    }

    /// Same substitution guard, origin-form vs. origin-form (no scheme at
    /// all): a client claiming a different path outright must be rejected.
    #[test]
    fn digest_rejects_origin_form_uri_with_wrong_path() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let client_ctx = RequestContext::new("GET", "/other/path");
        let header = respond(
            &v.challenge(),
            &client_ctx,
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream/media.m3u8"),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn digest_uri_matches_unit_cases() {
        // Origin-form, identical.
        assert!(digest_uri_matches("/a/b", "/a/b", Some("host")));
        // Absolute-form whose path matches.
        assert!(digest_uri_matches("http://host/a/b", "/a/b", Some("host")));
        assert!(digest_uri_matches(
            "https://host:8080/a/b?q=1",
            "/a/b?q=1",
            Some("host:8080")
        ));
        // Wrong path in either form.
        assert!(!digest_uri_matches("/a/c", "/a/b", Some("host")));
        assert!(!digest_uri_matches("http://host/a/c", "/a/b", Some("host")));
        // Not a suffix/prefix rubber stamp.
        assert!(!digest_uri_matches(
            "http://host/x/a/b",
            "/a/b",
            Some("host")
        ));
        assert!(!digest_uri_matches("/a/b/extra", "/a/b", Some("host")));
        // Absolute-form with no path at all never matches a non-empty path.
        assert!(!digest_uri_matches("http://host", "/a/b", Some("host")));
    }

    #[test]
    fn digest_uri_match_is_not_loosened_by_url_normalisation() {
        // The client hashed a spelling that is NOT the request-target, even
        // though the url crate would normalise it to one.
        assert!(!digest_uri_matches("http://h/a/../b", "/b", Some("h")));
        assert!(!digest_uri_matches("http://h/%2e%2e/b", "/b", Some("h")));
        assert!(!digest_uri_matches("http://h/./b", "/b", Some("h")));
        assert!(!digest_uri_matches("HTTP://H/b", "/b", Some("host")));
        assert!(!digest_uri_matches("http://h:80/b", "/b", Some("h:80")));
        assert!(!digest_uri_matches("http://h", "/", Some("h")));
        assert!(!digest_uri_matches("http://h/b#frag", "/b", Some("h")));
        assert!(!digest_uri_matches("http://[::1/b", "/b", Some("[::1")));
        // Normalised absolute-form still matches.
        assert!(!digest_uri_matches("http://h/b", "/b", None));
        assert!(!digest_uri_matches("http://h/b", "/b", Some("other")));
        assert!(!digest_uri_matches("http://h/b", "/b", Some("h/x")));
        assert!(digest_uri_matches("http://h/b", "/b", Some("H:80")));
        assert!(digest_uri_matches(
            "http://h/b?x=1&y=2",
            "/b?x=1&y=2",
            Some("h")
        ));
        assert!(digest_uri_matches(
            "http://[2001:db8::1]:8080/b",
            "/b",
            Some("[2001:db8::1]:8080")
        ));
        assert!(digest_uri_matches(
            "rtsp://cam:554/live/ch1",
            "/live/ch1",
            Some("cam:554")
        ));
        assert!(digest_uri_matches(
            "rtsp://cam/live/ch1",
            "rtsp://cam/live/ch1",
            None
        ));
    }

    #[test]
    fn bearer_wrong_token_is_unauthorized() {
        let v = Verifier::new(Credentials::bearer("right-token"), REALM).expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::bearer("wrong-token"),
        )
        .unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream"),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn missing_authorization_header_is_unauthorized() {
        let v = Verifier::new(Credentials::bearer("tok"), REALM).expect("OS random source");
        assert_eq!(
            verify_auth(&v, None, "GET", "/stream"),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn wrong_scheme_header_is_unauthorized() {
        // A Basic-configured verifier must reject a Bearer-shaped header
        // (and vice versa) rather than mis-parsing it as a match.
        let v = Verifier::new(
            Credentials::Basic {
                username: "admin".into(),
                password: "12345".into(),
            },
            REALM,
        )
        .expect("OS random source");
        assert_eq!(
            verify_auth(&v, Some("Bearer sometoken"), "GET", "/stream"),
            AuthResult::Unauthorized
        );
    }

    // --- Forwarded (reverse-proxy forwarded-auth, issue #663 extensibility
    // wave part 1) ---

    #[test]
    fn forwarded_challenge_is_bare_scheme_name() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        assert_eq!(v.challenge(), "Forwarded");
    }

    /// Biting test: a request carrying the configured user header (non-empty)
    /// must verify `Ok` — this is the whole trust mechanism, no secret is
    /// ever compared.
    #[test]
    fn forwarded_with_user_header_present_is_ok() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        let headers: &[(&str, &str)] = &[("X-Forwarded-User", "alice")];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.verify(&ctx), AuthResult::Ok);
    }

    #[test]
    fn user_is_the_one_verified() {
        let headers: &[(&str, &str)] = &[("X-Forwarded-User", " alice ")];
        let ctx = RequestContext::new("GET", "/stream").with_headers(headers);
        let forwarded =
            Verifier::forwarded_from("X-Forwarded-User", None, TrustedProxy::loopback());
        assert_eq!(forwarded.user(&ctx).as_deref(), Some("alice"));
        let basic = Verifier::new(
            Credentials::Basic {
                username: "bob".into(),
                password: "pw".into(),
            },
            REALM,
        )
        .unwrap();
        assert_eq!(basic.user(&ctx).as_deref(), Some("bob"));
        let clock = || "2026-12-24T12:00:00Z".parse().unwrap();
        let digest = Verifier::digest("carol", "pw", REALM, TEST_DIGEST, clock).unwrap();
        assert_eq!(digest.user(&ctx).as_deref(), Some("carol"));
        assert_eq!(
            Verifier::new(Credentials::bearer("token"), REALM)
                .unwrap()
                .user(&ctx),
            None
        );
    }

    /// Biting test: a request with no user header at all must `Unauthorized`
    /// — the whole point of the scheme is that only a trusted proxy having
    /// authenticated the caller sets it.
    #[test]
    fn forwarded_from_accepts_only_listed_peers() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            None,
            [
                TrustedProxy::loopback(),
                vec!["198.51.100.0/24".parse().unwrap()],
            ]
            .concat(),
        );
        let headers: &[(&str, &str)] = &[("X-Forwarded-User", "alice")];
        let from = |peer: Option<&str>| {
            let mut ctx = RequestContext::new("GET", "/x").with_headers(headers);
            if let Some(peer) = peer {
                ctx = ctx.with_peer_addr(peer.parse().unwrap());
            }
            v.verify(&ctx)
        };
        assert_eq!(from(Some("127.0.0.1:1")), AuthResult::Ok);
        assert_eq!(from(Some("[::1]:1")), AuthResult::Ok);
        assert_eq!(from(Some("[::ffff:127.0.0.1]:1")), AuthResult::Ok);
        assert_eq!(from(Some("198.51.100.77:1")), AuthResult::Ok);
        assert_eq!(from(Some("203.0.113.9:1")), AuthResult::Unauthorized);
        assert_eq!(
            from(Some("[::ffff:203.0.113.9]:1")),
            AuthResult::Unauthorized
        );
        assert_eq!(from(None), AuthResult::Unauthorized);
    }

    #[test]
    fn forwarded_from_with_no_proxies_trusts_nobody() {
        let v = Verifier::forwarded_from("X-Forwarded-User", None, Vec::new());
        let headers: &[(&str, &str)] = &[("X-Forwarded-User", "alice")];
        let ctx = RequestContext::new("GET", "/x")
            .with_headers(headers)
            .with_peer_addr("127.0.0.1:1".parse().unwrap());
        assert_eq!(v.verify(&ctx), AuthResult::Unauthorized);
    }

    #[test]
    fn forwarded_without_user_header_is_unauthorized() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        let ctx = RequestContext::new("GET", "/stream").with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.verify(&ctx), AuthResult::Unauthorized);
    }

    /// An empty (but present) user header must not count as authenticated —
    /// otherwise a proxy bug forwarding an empty header would silently grant
    /// access.
    #[test]
    fn forwarded_with_empty_user_header_is_unauthorized() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        let headers: &[(&str, &str)] = &[("X-Forwarded-User", "")];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.verify(&ctx), AuthResult::Unauthorized);
    }

    /// The user-header lookup is case-insensitive, matching real HTTP header
    /// semantics (RFC 7230 §3.2) rather than a literal-string match.
    #[test]
    fn forwarded_user_header_lookup_is_case_insensitive() {
        let v = Verifier::forwarded_from("X-Forwarded-User", None, TrustedProxy::loopback());
        let headers: &[(&str, &str)] = &[("x-forwarded-user", "alice")];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.verify(&ctx), AuthResult::Ok);
    }

    /// Biting test: `forwarded_for` reads the configured header's value back
    /// out of the request context — the mechanism the origin middleware uses
    /// to surface the proxy-forwarded client IP to tracing.
    #[test]
    fn forwarded_for_reads_configured_header() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        let headers: &[(&str, &str)] = &[
            ("X-Forwarded-User", "alice"),
            ("X-Forwarded-For", "203.0.113.7"),
        ];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.forwarded_for(&ctx), Some("203.0.113.7"));
    }

    /// With no `forwarded_for_header` configured, `forwarded_for` is always
    /// `None`, even if an `X-Forwarded-For` header happens to be present.
    #[test]
    fn forwarded_for_is_none_when_not_configured() {
        let v = Verifier::forwarded_from("X-Forwarded-User", None, TrustedProxy::loopback());
        let headers: &[(&str, &str)] = &[("X-Forwarded-For", "203.0.113.7")];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.forwarded_for(&ctx), None);
    }

    /// `forwarded_for` is always `None` for a non-`Forwarded` verifier, even
    /// if the request happens to carry an `X-Forwarded-For` header.
    #[test]
    fn forwarded_for_is_none_for_non_forwarded_verifier() {
        let v = Verifier::new(Credentials::bearer("tok"), REALM).expect("OS random source");
        let headers: &[(&str, &str)] = &[("X-Forwarded-For", "203.0.113.7")];
        let ctx = RequestContext::new("GET", "/stream")
            .with_headers(headers)
            .with_peer_addr(PROXY_PEER.parse().unwrap());
        assert_eq!(v.forwarded_for(&ctx), None);
    }

    /// Debug must never need to redact anything for `Forwarded` (no secret is
    /// involved), but must still not panic and must name the scheme.
    #[test]
    fn forwarded_debug_names_scheme() {
        let v = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            TrustedProxy::loopback(),
        );
        let debug = format!("{v:?}");
        assert!(debug.contains("Forwarded"), "debug: {debug}");
    }

    #[test]
    fn a_duplicate_authorization_header_is_a_bad_request_for_every_header_scheme() {
        let verifiers = [
            Verifier::new(Credentials::bearer("tok"), REALM).expect("OS random source"),
            Verifier::new(
                Credentials::Basic {
                    username: "u".into(),
                    password: "p".into(),
                },
                REALM,
            )
            .expect("OS random source"),
            Verifier::digest("u", "p", REALM, TEST_DIGEST, jiff::Timestamp::now)
                .expect("OS random source"),
        ];
        let headers: &[(&str, &str)] = &[
            ("Authorization", "Bearer tok"),
            ("authorization", "Bearer other"),
        ];
        for v in &verifiers {
            let ctx = RequestContext::new("GET", "/x").with_headers(headers);
            assert_eq!(v.verify(&ctx), AuthResult::BadRequest, "{v:?}");
        }
        let one: &[(&str, &str)] = &[("Authorization", "Bearer tok")];
        let ctx = RequestContext::new("GET", "/x").with_headers(one);
        assert_eq!(verifiers[0].verify(&ctx), AuthResult::Ok);
    }

    // --- SignedUrl (issue #747) — the scheme's own biting tests (sign/
    // verify round trip, cross-route replay, expiry, key rotation, IP
    // scoping, malformed input) live in `crate::signed_url`'s test module;
    // these just cover `Verifier`'s own surface (`challenge`/`Debug`).

    #[test]
    fn signed_url_challenge_is_bare_scheme_name() {
        let keys = SignedUrlKeySet::new([("k".to_string(), vec![0u8; 32])]).unwrap();
        let v = Verifier::signed_url(keys, jiff::Timestamp::now);
        assert_eq!(v.challenge(), "SignedUrl");
    }

    #[test]
    fn signed_url_debug_names_scheme_and_never_leaks_secret() {
        let secret = b"super-secret-32-byte-hmac-key!!!".to_vec();
        let keys = SignedUrlKeySet::new([("k".to_string(), secret.clone())]).unwrap();
        let v = Verifier::signed_url(keys, jiff::Timestamp::now);
        let debug = format!("{v:?}");
        assert!(debug.contains("SignedUrl"), "debug: {debug}");
        assert!(
            !debug.contains(std::str::from_utf8(&secret).unwrap()),
            "debug: {debug}"
        );
    }

    // Regression: an oversized Digest `Authorization` header (way more
    // `key=value` fields than any real client sends) must be rejected
    // outright rather than parsed into an unbounded `HashMap` — and must
    // never panic. Must FAIL if the `MAX_DIGEST_FIELDS` cap in
    // `verify_digest` is ever removed.
    #[test]
    fn oversized_digest_header_is_rejected_not_parsed() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let mut huge = String::from("Digest ");
        for i in 0..(MAX_DIGEST_FIELDS + 1) {
            if i > 0 {
                huge.push(',');
            }
            huge.push_str(&format!("k{i}=\"v{i}\""));
        }
        assert_eq!(
            verify_auth(&v, Some(&huge), "DESCRIBE", "rtsp://cam/live"),
            AuthResult::Unauthorized,
            "oversized Digest header must not be accepted"
        );
    }

    fn digest_verifier_at(now: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Verifier {
        digest_verifier_with(now, TEST_DIGEST)
    }

    fn digest_verifier_with(
        now: std::sync::Arc<std::sync::atomic::AtomicU64>,
        limits: DigestLimits,
    ) -> Verifier {
        Verifier::digest("admin", "12345", REALM, limits, move || {
            jiff::Timestamp::from_second(
                i64::try_from(now.load(std::sync::atomic::Ordering::SeqCst)).unwrap_or(0),
            )
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        })
        .expect("OS random source")
    }

    fn digest_header(challenge: &str, uri: &str) -> String {
        respond(
            challenge,
            &RequestContext::new("GET", uri),
            Credentials::new("admin", "12345"),
        )
        .unwrap()
    }

    /// Rewrites the `nc` and `response` fields of a Digest header as a client
    /// would for its `nc`-th request under the same nonce + cnonce.
    fn with_nc(header: &str, nc: u32, uri: &str) -> String {
        let field = |name: &str| {
            let start = header.find(&format!("{name}=")).unwrap() + name.len() + 1;
            let rest = &header[start..];
            let rest = rest.trim_start_matches('"');
            let end = rest.find(['"', ',']).unwrap_or(rest.len());
            rest[..end].to_string()
        };
        let (nonce, cnonce, old_nc, old_resp) = (
            field("nonce"),
            field("cnonce"),
            field("nc"),
            field("response"),
        );
        let nc = format!("{nc:08x}");
        let ha1 = md5_hex(format!("admin:{REALM}:12345"));
        let ha2 = md5_hex(format!("GET:{uri}"));
        let resp = md5_hex(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
        header
            .replace(&format!("nc={old_nc}"), &format!("nc={nc}"))
            .replace(&old_resp, &resp)
    }

    // --- r09-W2: scheme token must be matched case-insensitively (RFC 7235
    // §2.1: auth-scheme is a `token`) ---

    #[test]
    fn basic_scheme_is_matched_case_insensitively() {
        let v = Verifier::new(
            Credentials::Basic {
                username: "admin".into(),
                password: "12345".into(),
            },
            REALM,
        )
        .expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::new("admin", "12345"),
        )
        .unwrap();
        assert!(header.starts_with("Basic "));
        let lower = header.replacen("Basic ", "basic ", 1);
        assert_eq!(
            verify_auth(&v, Some(&lower), "GET", "/stream"),
            AuthResult::Ok,
            "lower-case scheme token must verify identically to the canonical case"
        );
    }

    #[test]
    fn bearer_scheme_is_matched_case_insensitively() {
        let v = Verifier::new(Credentials::bearer("mytoken123"), REALM).expect("OS random source");
        let header = respond(
            &v.challenge(),
            &RequestContext::new("GET", "/stream"),
            Credentials::bearer("mytoken123"),
        )
        .unwrap();
        assert!(header.starts_with("Bearer "));
        let mixed = header.replacen("Bearer ", "BEARER ", 1);
        assert_eq!(
            verify_auth(&v, Some(&mixed), "GET", "/stream"),
            AuthResult::Ok,
            "mixed-case scheme token must verify identically to the canonical case"
        );
    }

    #[test]
    fn digest_scheme_is_matched_case_insensitively() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/index.m3u8";
        let header = digest_header(&v.challenge(), uri);
        assert!(header.starts_with("Digest "));
        let lower = header.replacen("Digest ", "digest ", 1);
        assert_eq!(
            verify_auth(&v, Some(&lower), "GET", uri),
            AuthResult::Ok,
            "lower-case scheme token must verify identically to the canonical case"
        );
    }

    /// r09-W2: a quoted field value containing a literal comma must not be
    /// split into two bogus fields. Uses the `uri` field specifically (not
    /// `realm`) because `uri` is checked for exact equivalence against the
    /// request ([`digest_uri_matches`]) — the naive `header.split(',')` this
    /// replaced would truncate `uri` at the embedded comma, and the
    /// truncated value provably does NOT match the (untruncated)
    /// `request_uri`, so the defect bites rather than passing by
    /// coincidence.
    #[test]
    fn digest_field_parser_respects_quoted_commas() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/a,b/index.m3u8";
        let header = digest_header(&v.challenge(), uri);
        assert!(header.contains(&format!("uri=\"{uri}\"")));
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", uri),
            AuthResult::Ok,
            "a comma inside the quoted uri field must not fragment the field list"
        );
    }

    // --- r09-W3: qop/algorithm must be validated, not merely hashed ---

    /// Pre-fix, `check_digest` never inspected the `algorithm` field's
    /// value — it hashed with plain MD5 regardless, so a request that
    /// *claims* an algorithm this server does not implement (and for which
    /// the real RFC 7616 HA1 construction differs, e.g. `MD5-sess`) was
    /// silently accepted anyway. Splicing a false `algorithm=SHA-256` label
    /// onto an otherwise-valid MD5-computed header must now be rejected.
    #[test]
    fn digest_rejects_unsupported_algorithm_label() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/index.m3u8";
        let header = digest_header(&v.challenge(), uri);
        assert!(header.contains("algorithm=MD5"));
        let relabeled = header.replacen("algorithm=MD5", "algorithm=SHA-256", 1);
        assert_eq!(
            verify_auth(&v, Some(&relabeled), "GET", uri),
            AuthResult::Unauthorized,
            "a header claiming an unimplemented algorithm must not verify"
        );
    }

    /// Same defect for `qop`: pre-fix, the `qop` field's value was hashed
    /// verbatim into the response formula without checking it was `auth` —
    /// this server only ever implements the `qop=auth` construction (no
    /// `auth-int` entity-body hashing). A client that labels its request
    /// `qop=auth-int` but computes `response` with this server's plain
    /// `qop=auth` formula (substituting the literal string `auth-int` for
    /// the `qop` slot, since that is all the formula does with the field)
    /// must be rejected — recomputing `response` to match is what makes
    /// this bite instead of merely observing an incidental hash mismatch.
    #[test]
    fn digest_rejects_non_auth_qop() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/index.m3u8";
        let header = digest_header(&v.challenge(), uri);
        let field = |name: &str| {
            let start = header.find(&format!("{name}=")).unwrap() + name.len() + 1;
            let rest = &header[start..];
            let rest = rest.trim_start_matches('"');
            let end = rest.find(['"', ',']).unwrap_or(rest.len());
            rest[..end].to_string()
        };
        let (nonce, cnonce, nc, response) = (
            field("nonce"),
            field("cnonce"),
            field("nc"),
            field("response"),
        );
        let ha1 = md5_hex(format!("admin:{REALM}:12345"));
        let ha2 = md5_hex(format!("GET:{uri}"));
        let recomputed = md5_hex(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth-int:{ha2}"));
        let relabeled = header
            .replacen("qop=auth", "qop=auth-int", 1)
            .replace(&response, &recomputed);
        assert_eq!(
            verify_auth(&v, Some(&relabeled), "GET", uri),
            AuthResult::Unauthorized,
            "a header claiming qop=auth-int must not verify even when response \
             was (mis)computed with the qop=auth formula"
        );
    }

    #[test]
    fn digest_increasing_nc_is_accepted_and_repeated_nc_rejected() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/index.m3u8";
        let first = digest_header(&v.challenge(), uri);
        assert_eq!(verify_auth(&v, Some(&first), "GET", uri), AuthResult::Ok);
        let second = with_nc(&first, 2, uri);
        assert_eq!(verify_auth(&v, Some(&second), "GET", uri), AuthResult::Ok);
        let third = with_nc(&first, 3, uri);
        assert_eq!(verify_auth(&v, Some(&third), "GET", uri), AuthResult::Ok);
        assert_eq!(
            verify_auth(&v, Some(&second), "GET", uri),
            AuthResult::Unauthorized,
            "an nc already accepted must be rejected"
        );
    }

    #[test]
    fn digest_expired_nonce_is_rejected_with_stale_challenge() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now.clone());
        let uri = "/stream/index.m3u8";
        let header = digest_header(&v.challenge(), uri);
        now.fetch_add(
            TEST_DIGEST.nonce_lifetime.as_secs(),
            std::sync::atomic::Ordering::SeqCst,
        );
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", uri),
            AuthResult::Unauthorized
        );
        let headers = [("authorization", header.as_str())];
        let ctx = RequestContext::new("GET", uri).with_headers(&headers);
        let challenge = v.challenge_for(&ctx);
        assert!(challenge.ends_with(", stale=true"), "got: {challenge}");
        // The fresh nonce from that challenge verifies.
        let retry = digest_header(&challenge, uri);
        assert_eq!(verify_auth(&v, Some(&retry), "GET", uri), AuthResult::Ok);
        // A wrong password on an expired nonce is not stale.
        let wrong = respond(
            &v.challenge(),
            &RequestContext::new("GET", uri),
            Credentials::new("admin", "WRONG"),
        )
        .unwrap();
        now.fetch_add(
            TEST_DIGEST.nonce_lifetime.as_secs(),
            std::sync::atomic::Ordering::SeqCst,
        );
        let headers = [("authorization", wrong.as_str())];
        let ctx = RequestContext::new("GET", uri).with_headers(&headers);
        assert!(!v.challenge_for(&ctx).contains("stale"));
    }

    #[test]
    fn digest_nonce_with_wrong_mac_is_rejected() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let uri = "/stream/index.m3u8";
        let challenge = v.challenge();
        let start = challenge.find("nonce=\"").unwrap() + "nonce=\"".len();
        let nonce = &challenge[start..start + NONCE_LEN * 2];
        // Flip the last hex digit of the MAC, keeping the timestamp + salt.
        let last = nonce.as_bytes()[nonce.len() - 1];
        let flipped = if last == b'0' { '1' } else { '0' };
        let forged_nonce = format!("{}{flipped}", &nonce[..nonce.len() - 1]);
        let forged = challenge.replace(nonce, &forged_nonce);
        let header = digest_header(&forged, uri);
        assert!(header.contains(&forged_nonce));
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", uri),
            AuthResult::Unauthorized
        );
        // A nonce from a different verifier (different secret) is rejected too.
        let other = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let header = digest_header(&other.challenge(), uri);
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", uri),
            AuthResult::Unauthorized
        );
    }

    #[test]
    fn digest_out_of_order_nc_within_window_is_accepted_once() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/part.m4s";
        let first = digest_header(&v.challenge(), uri);
        assert_eq!(verify_auth(&v, Some(&first), "GET", uri), AuthResult::Ok);
        let nc = |n| with_nc(&first, n, uri);
        // 6 overtakes 5 in flight: both are fresh.
        assert_eq!(verify_auth(&v, Some(&nc(6)), "GET", uri), AuthResult::Ok);
        assert_eq!(verify_auth(&v, Some(&nc(5)), "GET", uri), AuthResult::Ok);
        assert_eq!(
            verify_auth(&v, Some(&nc(5)), "GET", uri),
            AuthResult::Unauthorized,
            "nc 5 a second time is a replay"
        );
        assert_eq!(
            verify_auth(&v, Some(&nc(6)), "GET", uri),
            AuthResult::Unauthorized
        );
        // Jump ahead; the oldest value the window still holds is accepted,
        // one further below is refused.
        let top = 200;
        assert_eq!(verify_auth(&v, Some(&nc(top)), "GET", uri), AuthResult::Ok);
        assert_eq!(
            verify_auth(&v, Some(&nc(top - NC_WINDOW - 1)), "GET", uri),
            AuthResult::Unauthorized,
            "an nc 65 below the highest is outside the window"
        );
        assert_eq!(
            verify_auth(&v, Some(&nc(top - NC_WINDOW)), "GET", uri),
            AuthResult::Ok
        );
    }

    #[test]
    fn digest_nc_table_evicts_least_recently_used_pair() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_with(
            now,
            DigestLimits {
                nc_capacity: 4,
                ..TEST_DIGEST
            },
        );
        let uri = "/s";
        let headers: Vec<String> = (0..4).map(|_| digest_header(&v.challenge(), uri)).collect();
        for h in &headers {
            assert_eq!(verify_auth(&v, Some(h), "GET", uri), AuthResult::Ok);
        }
        // Pair 0 is the oldest issued but stays in use.
        assert_eq!(
            verify_auth(&v, Some(&with_nc(&headers[0], 2, uri)), "GET", uri),
            AuthResult::Ok
        );
        let newcomer = digest_header(&v.challenge(), uri);
        assert_eq!(verify_auth(&v, Some(&newcomer), "GET", uri), AuthResult::Ok);
        let VerifierScheme::Digest { nonces, .. } = &v.scheme else {
            unreachable!()
        };
        assert_eq!(nonces.table().entries.len(), 4);
        // Pair 0 was not the one dropped: its replay window is intact.
        assert_eq!(
            verify_auth(&v, Some(&with_nc(&headers[0], 2, uri)), "GET", uri),
            AuthResult::Unauthorized
        );
        assert_eq!(
            verify_auth(&v, Some(&with_nc(&headers[0], 3, uri)), "GET", uri),
            AuthResult::Ok
        );
        // Pair 1 (least recently used) was dropped: its replay is refused and
        // answered as stale so the client picks up a fresh nonce.
        let replay = with_nc(&headers[1], 2, uri);
        assert_eq!(
            verify_auth(&v, Some(&replay), "GET", uri),
            AuthResult::Unauthorized
        );
        let hdrs = [("authorization", replay.as_str())];
        let ctx = RequestContext::new("GET", uri).with_headers(&hdrs);
        let challenge = v.challenge_for(&ctx);
        assert!(challenge.ends_with(", stale=true"), "got: {challenge}");
        let retry = digest_header(&challenge, uri);
        assert_eq!(verify_auth(&v, Some(&retry), "GET", uri), AuthResult::Ok);
    }

    #[test]
    fn digest_clock_stepping_back_does_not_backdate_nonces() {
        let start = 1_000_000;
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(start));
        let v = digest_verifier_at(now.clone());
        let uri = "/s";
        let before = digest_header(&v.challenge(), uri);
        // Step the clock back by more than a nonce lifetime.
        now.store(
            start - 2 * TEST_DIGEST.nonce_lifetime.as_secs(),
            std::sync::atomic::Ordering::SeqCst,
        );
        let during = digest_header(&v.challenge(), uri);
        assert_eq!(verify_auth(&v, Some(&during), "GET", uri), AuthResult::Ok);
        assert_eq!(verify_auth(&v, Some(&before), "GET", uri), AuthResult::Ok);
        // When the clock returns, the nonce issued meanwhile is still young.
        now.store(
            start + TEST_DIGEST.nonce_lifetime.as_secs() - 1,
            std::sync::atomic::Ordering::SeqCst,
        );
        let again = with_nc(&during, 2, uri);
        assert_eq!(verify_auth(&v, Some(&again), "GET", uri), AuthResult::Ok);
    }

    #[test]
    fn digest_replayed_request_is_rejected() {
        let v = Verifier::digest("admin", "12345", REALM, TEST_DIGEST, jiff::Timestamp::now)
            .expect("OS random source");
        let ctx = RequestContext::new("GET", "/stream/index.m3u8");
        let header = respond(&v.challenge(), &ctx, Credentials::new("admin", "12345")).unwrap();
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream/index.m3u8"),
            AuthResult::Ok
        );
        assert_eq!(
            verify_auth(&v, Some(&header), "GET", "/stream/index.m3u8"),
            AuthResult::Unauthorized,
            "same nonce + nc + cnonce must not verify twice"
        );
    }

    #[test]
    fn debug_never_leaks_password_or_token() {
        let v = Verifier::digest(
            "admin",
            "supersecret",
            REALM,
            TEST_DIGEST,
            jiff::Timestamp::now,
        )
        .expect("OS random source");
        let debug = format!("{v:?}");
        assert!(!debug.contains("supersecret"), "debug: {debug}");

        let v =
            Verifier::new(Credentials::bearer("topsecrettoken"), REALM).expect("OS random source");
        let debug = format!("{v:?}");
        assert!(!debug.contains("topsecrettoken"), "debug: {debug}");
    }

    /// RFC 2617 §3.5 worked example: pins the Digest MD5 chain.
    #[test]
    fn digest_md5_matches_rfc2617_worked_example() {
        use md5::{Digest as _, Md5};
        let ha1 = hex_of(Md5::digest(b"Mufasa:testrealm@host.com:Circle Of Life"));
        let ha2 = hex_of(Md5::digest(b"GET:/dir/index.html"));
        let resp = hex_of(Md5::digest(
            format!("{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:00000001:0a4f113b:auth:{ha2}")
                .as_bytes(),
        ));
        assert_eq!(resp, "6629fae49393a05397450978507c4ef1");
    }

    fn hex_of(bytes: impl AsRef<[u8]>) -> String {
        bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// RFC 7617 §2 example: pins Basic base64 encode/decode incl. padding.
    #[test]
    fn basic_credentials_base64_matches_rfc7617_example() {
        use broadcast_common::base64::{base64_decode_strict, base64_encode};
        let enc = base64_encode(b"Aladdin:open sesame");
        assert_eq!(enc, "QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        let dec = base64_decode_strict("QWxhZGRpbjpvcGVuIHNlc2FtZQ==").unwrap();
        assert_eq!(dec, b"Aladdin:open sesame");
    }

    /// Production-path pin: the RFC 2617 §3.5 worked example through the
    /// crate's own `md5_hex` (what `check_digest` computes HA1/HA2/response
    /// with) and `constant_time_eq` (what it compares with). `check_digest`
    /// itself also needs a nonce this `DigestNonces` minted, which the RFC's
    /// fixed nonce is not, so the chain is driven through those two
    /// production helpers instead.
    #[test]
    fn production_digest_chain_matches_rfc2617_and_rejects_altered() {
        let ha1 = md5_hex("Mufasa:testrealm@host.com:Circle Of Life".to_string());
        let ha2 = md5_hex("GET:/dir/index.html".to_string());
        let expected = md5_hex(format!(
            "{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:00000001:0a4f113b:auth:{ha2}"
        ));
        let rfc = "6629fae49393a05397450978507c4ef1";
        assert!(constant_time_eq(expected.as_bytes(), rfc.as_bytes()));
        // One character altered: must not compare equal.
        let altered = "6629fae49393a05397450978507c4ef2";
        assert!(!constant_time_eq(expected.as_bytes(), altered.as_bytes()));
    }

    /// Production-path pin: RFC 7617 §2 (`Aladdin:open sesame`) through
    /// `verify_basic`, the function `Verifier::verify` dispatches Basic to.
    #[test]
    fn production_basic_verify_matches_rfc7617_and_rejects_altered() {
        let ok = "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==";
        assert!(verify_basic(ok, "Aladdin", "open sesame"));
        // One character altered in the payload (`Q` -> `R`).
        let altered = "Basic RWxhZGRpbjpvcGVuIHNlc2FtZQ==";
        assert!(!verify_basic(altered, "Aladdin", "open sesame"));
        assert!(!verify_basic(ok, "Aladdin", "open sesamf"));
    }

    #[test]
    fn an_unavailable_random_source_is_a_typed_error_not_a_secret_or_a_panic() {
        let failed = DigestNonces::from_source(TEST_DIGEST, |_| Err(crate::Error::RandomSource));
        assert!(matches!(failed, Err(crate::Error::RandomSource)));
        let filled = DigestNonces::from_source(TEST_DIGEST, |bytes| {
            bytes.fill(7);
            Ok(())
        });
        assert!(filled.is_ok());
    }

    /// RFC 4303 §3.4.3 sliding window, driven directly: a jump records every
    /// value below the new highest as unseen, an accepted `nc` is refused when
    /// replayed, and a jump past the window drops everything older.
    #[test]
    fn nc_window_accepts_unseen_values_once_and_refuses_replays() {
        let mut entry = NcEntry {
            stamp: NonceStamp { time: 0, seq: 0 },
            highest: 0,
            window: 0,
        };
        assert!(entry.accept(1));
        assert!(entry.accept(5), "a jump of four is fresh");
        assert!(!entry.accept(1), "1 is below the jump, inside the window");
        assert!(!entry.accept(5));
        assert!(entry.accept(3), "3 was skipped, never accepted");
        assert!(!entry.accept(3));
        assert!(entry.accept(4));
        assert!(entry.accept(2));
        assert!(!entry.accept(2));

        assert!(entry.accept(70));
        assert!(
            !entry.accept(5),
            "65 below the highest is outside the window"
        );
        assert!(entry.accept(6), "64 below the highest is inside the window");
        assert!(!entry.accept(6));
        assert!(entry.accept(69));
        assert!(!entry.accept(69));
        assert_eq!(entry.highest, 70);
    }

    #[test]
    fn digest_out_of_order_nc_replay_is_refused() {
        let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let v = digest_verifier_at(now);
        let uri = "/stream/part.m4s";
        let first = digest_header(&v.challenge(), uri);
        assert_eq!(verify_auth(&v, Some(&first), "GET", uri), AuthResult::Ok);
        let nc = |n| with_nc(&first, n, uri);
        assert_eq!(verify_auth(&v, Some(&nc(5)), "GET", uri), AuthResult::Ok);
        assert_eq!(verify_auth(&v, Some(&nc(3)), "GET", uri), AuthResult::Ok);
        assert_eq!(
            verify_auth(&v, Some(&nc(3)), "GET", uri),
            AuthResult::Unauthorized
        );
        assert_eq!(
            verify_auth(&v, Some(&nc(1)), "GET", uri),
            AuthResult::Unauthorized
        );
    }

    /// RFC 8187 §3.2.1: `value-chars` is `pct-encoded` or `attr-char` only.
    /// A space, a control byte, or any other delimiter is not an `attr-char`
    /// and must not pass the `username*` syntax gate.
    #[test]
    fn ext_value_syntax_rejects_bytes_outside_attr_char() {
        for bad in [
            "UTF-8''adm in",
            "UTF-8''adm\tin",
            "UTF-8''adm\u{7f}in",
            "UTF-8''a/b",
            "UTF-8''a\"b",
            "UTF-8''a%2",
        ] {
            assert!(decode_ext_value(bad).is_none(), "{bad:?}");
        }
        assert_eq!(decode_ext_value("UTF-8''ad%6din").as_deref(), Some("admin"));
        assert_eq!(decode_ext_value("utf-8''admin").as_deref(), Some("admin"));
    }

    #[test]
    fn digest_presets_pin_every_server_field_as_a_literal() {
        use broadcast_core::Profile;
        let l = DigestLimits::for_profile(Profile::Server);
        assert_eq!(l.nonce_lifetime, Duration::from_secs(600));
        assert_eq!(l.nc_capacity, 4096);
    }

    #[test]
    fn digest_presets_pin_every_headend_field_as_a_literal() {
        use broadcast_core::Profile;
        let l = DigestLimits::for_profile(Profile::Headend);
        assert_eq!(l.nonce_lifetime, Duration::from_secs(900));
        assert_eq!(l.nc_capacity, 16 * 1024);
    }

    #[test]
    fn digest_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let values = Profile::ALL.map(|p| {
            let l = DigestLimits::for_profile(p);
            (l.nonce_lifetime, l.nc_capacity)
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1)
        );
    }
}
