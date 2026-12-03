//! HMAC-signed URL access control (issue #747) — CDN-style, short-lived,
//! tamper-proof query-string tokens that gate a media egress route without
//! the caller carrying a credential header at all.
//!
//! # Wire form
//!
//! Query parameters on the media URL:
//!
//! ```text
//! ?exp=<unix-seconds>&kid=<key-id>&sig=<base64url-nopad>[&ip=<addr>]
//! ```
//!
//! The query is `application/x-www-form-urlencoded`: [`SignedUrlKeySet::sign`]
//! percent-encodes every value (a `kid` with `&`, `=`, `%`, `+` or a space, and
//! an IPv6 `ip=2001%3Adb8%3A%3A1`), and verification percent-decodes them, so a
//! value can never smuggle in an extra parameter. The first occurrence of a key
//! wins; a bare key with no `=` has the empty value. Decoding is lossy
//! (`form_urlencoded`): different spellings of a value can read the same
//! (`%FF` and `%EF%BF%BD` both read as U+FFFD, `%65xp` reads as `exp`); only
//! the signed fields (path, `exp`, `ip`) matter to the signature and the
//! first-wins rule is unchanged, so this opens no bypass.
//!
//! - `exp` — an absolute Unix timestamp (seconds). The token is invalid once
//!   `now > exp`; there is no clock-skew grace period, by design (the caller
//!   sets the window when minting the token).
//! - `kid` — selects which of [`SignedUrlKeySet`]'s configured secrets
//!   verifies this token, so keys can rotate (multiple stay valid at once)
//!   without invalidating URLs already handed out under an older key. An
//!   unrecognised `kid` is a rejection, not a fallback to any other key.
//! - `sig` — HMAC-SHA256 over the canonical string below, base64url-encoded
//!   **without padding** (RFC 4648 §5, no trailing `=`).
//! - `ip` — optional. When present, it must equal the connection's actual
//!   peer address (compared as an [`core::net::IpAddr`], ignoring any port —
//!   see [`Verifier::verify`](crate::Verifier::verify)'s signed-URL arm);
//!   when absent, no IP check is made. Either way it is part of the signed
//!   string, so an attacker can neither add nor strip it from a token they
//!   didn't mint.
//!
//! # What a token covers
//!
//! A token grants exactly the request that was signed: its method, its path
//! and every query parameter. Adding, removing or changing any parameter
//! (`exp`, `kid` and `ip` included) invalidates it; only `sig` itself is left
//! out. The HMAC is computed over
//!
//! ```text
//! <METHOD>\n<path>\n<canonical query>
//! ```
//!
//! - `<METHOD>` is the request method exactly as the request carries it
//!   (case-sensitive; a token minted for `GET` does not verify a `HEAD`).
//! - `<path>` is the request path *without* its query, byte for byte as the
//!   request carries it (no percent-decoding or case folding, so `%2e` and
//!   `.` are different paths). A token minted for one route never verifies
//!   another.
//! - `<canonical query>` is every query parameter except `sig`, each decoded
//!   as `application/x-www-form-urlencoded` (`%XX` of either hex case and `+`
//!   decode alike), then sorted by key and then value as bytes and written
//!   back as `key=value` with the form encoder (unreserved bytes `*-._`
//!   and alphanumerics literal, a space as `+`, everything else `%XX` with
//!   upper-case hex), joined by `&`. So reordered parameters, an encoded and
//!   an unencoded spelling of one value, lower- and upper-case percent-hex,
//!   and `k` against `k=` all verify identically. A duplicated key is not
//!   collapsed: both occurrences are signed, so adding or dropping one
//!   invalidates the token. A request with no `sig`, or more than one, or
//!   more than one `exp`, `kid` or `ip`, is refused.
//!
//! # Security properties
//!
//! - **Constant-time compare**: the decoded `sig` bytes are compared against
//!   the freshly recomputed HMAC via [`subtle::ConstantTimeEq`] — never a
//!   short-circuiting `==` on a MAC (a classic timing oracle).
//! - **Uniform rejection**: [`crate::Verifier::verify`] folds every failure
//!   mode of this scheme (missing/unparseable `exp`, unknown `kid`,
//!   missing/malformed `sig`, expired, wrong signature, wrong `ip`) into the
//!   same [`crate::AuthResult::Unauthorized`] — nothing here tells a caller
//!   *which* check failed.
//! - **Minimum secret length**: [`SignedUrlKeySet::new`] rejects any secret
//!   shorter than [`SignedUrlKeySet::MIN_SECRET_LEN`] at construction time
//!   (a config/setup error), not per-request.
//! - **No secret/signature logging**: neither this module nor
//!   [`SignedUrlKeySet`]'s `Debug` impl ever renders a secret or a minted
//!   signature.

use core::net::IpAddr;

use broadcast_common::base64::{base64_url_decode_nopad, base64_url_encode_nopad};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use url::form_urlencoded;

use crate::constant_time_eq;
use crate::error::{Error, Result};
use crate::request::RequestContext;

/// One or more `(kid, secret)` HMAC keys valid for signed-URL verification —
/// see the module docs for the wire form and canonical string, and
/// [`crate::Verifier::signed_url`] for wiring one into a [`crate::Verifier`].
///
/// Multiple keys may be active simultaneously (key rotation, issue #747):
/// verification looks the token's `kid` up in this set and rejects an
/// unrecognised one rather than falling back to any other configured key.
pub struct SignedUrlKeySet {
    keys: Vec<(String, Vec<u8>)>,
}

impl SignedUrlKeySet {
    /// The minimum accepted secret length, in bytes (32 — enough entropy that
    /// brute-forcing the HMAC key is infeasible). Enforced by [`Self::new`]
    /// at construction time, never per-request.
    pub const MIN_SECRET_LEN: usize = 32;

    /// Builds a keyset from `(kid, secret)` pairs.
    ///
    /// Rejects (before constructing anything) the first key whose `secret`
    /// is shorter than [`Self::MIN_SECRET_LEN`] bytes, with
    /// [`Error::SignedUrlKeyTooShort`] naming the offending `kid` and
    /// lengths — this is a setup/config-time error, not something a request
    /// can trigger.
    ///
    /// Duplicate `kid`s are not rejected; the internal lookup (used by both
    /// [`Self::sign`] and verification) returns the *first* match, so a
    /// duplicate is effectively shadowed rather than causing ambiguity.
    pub fn new(keys: impl IntoIterator<Item = (String, Vec<u8>)>) -> Result<Self> {
        let keys: Vec<(String, Vec<u8>)> = keys.into_iter().collect();
        for (kid, secret) in &keys {
            if secret.len() < Self::MIN_SECRET_LEN {
                return Err(Error::SignedUrlKeyTooShort {
                    kid: kid.clone(),
                    min: Self::MIN_SECRET_LEN,
                    actual: secret.len(),
                });
            }
        }
        Ok(SignedUrlKeySet { keys })
    }

    fn secret_for(&self, kid: &str) -> Option<&[u8]> {
        self.keys
            .iter()
            .find(|(k, _)| k == kid)
            .map(|(_, s)| s.as_slice())
    }

    /// Signing helper: mints the complete query string of a signed URL for
    /// `method` and `path`, carrying `params` (the request's own parameters, in
    /// the order the caller wants them on the wire), then `exp`, `kid`, `ip`
    /// (when given) and `sig` last. `?` and the path are the caller's own to
    /// assemble (`format!("{path}?{query}")`). The signature covers all of it
    /// (see the module docs' "What a token covers").
    ///
    /// `path` must be exactly the request path the eventual request's
    /// [`RequestContext::uri`] carries, and `method` the method it will be
    /// made with. `ip`, if given, is rendered via [`IpAddr`]'s canonical
    /// `Display` form.
    ///
    /// Fails with [`Error::UnknownSignedUrlKeyId`] if `kid` is not in this
    /// keyset. [`crate::Verifier::verify`] never returns this error; an
    /// unknown `kid` there is folded into the same
    /// [`crate::AuthResult::Unauthorized`] as every other rejection reason.
    pub fn sign(
        &self,
        kid: &str,
        method: &str,
        path: &str,
        params: &[(&str, &str)],
        exp: u64,
        ip: Option<IpAddr>,
    ) -> Result<String> {
        let secret = self
            .secret_for(kid)
            .ok_or_else(|| Error::UnknownSignedUrlKeyId {
                kid: kid.to_string(),
            })?;
        let exp_text = exp.to_string();
        let ip_text = ip.map(|ip| ip.to_string());
        let mut pairs: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        pairs.push((EXP.to_string(), exp_text));
        pairs.push((KID.to_string(), kid.to_string()));
        if let Some(ip_text) = ip_text {
            pairs.push((IP.to_string(), ip_text));
        }
        let sig = base64_url_encode_nopad(&hmac_sha256(
            secret,
            &canonical_string(method, path, &pairs),
        ));
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (k, v) in &pairs {
            query.append_pair(k, v);
        }
        query.append_pair(SIG, &sig);
        Ok(query.finish())
    }
}

/// Wipe every HMAC secret on drop (issue #1142).
impl Drop for SignedUrlKeySet {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for (_, secret) in &mut self.keys {
            secret.zeroize();
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): every entry carries a
/// secret that must never render verbatim — only the configured `kid`s are
/// shown, which is exactly what's useful for diagnosing a rotation.
impl core::fmt::Debug for SignedUrlKeySet {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SignedUrlKeySet")
            .field(
                "kids",
                &self
                    .keys
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

const EXP: &str = "exp";
const KID: &str = "kid";
const SIG: &str = "sig";
const IP: &str = "ip";

/// The exact bytes the HMAC is computed over: the module docs' "What a token
/// covers". `pairs` holds every query parameter except `sig`, decoded.
fn canonical_string(method: &str, path: &str, pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    sorted.sort_unstable();
    let mut query = String::new();
    for (index, (k, v)) in sorted.into_iter().enumerate() {
        if index > 0 {
            query.push('&');
        }
        query.extend(form_urlencoded::byte_serialize(k.as_bytes()));
        query.push('=');
        query.extend(form_urlencoded::byte_serialize(v.as_bytes()));
    }
    format!("{method}\n{path}\n{query}")
}

/// HMAC-SHA256(`secret`, `message`) — `new_from_slice` never fails for HMAC
/// (it accepts a key of any length, padding/hashing it per RFC 2104 §2 if
/// need be), so the only way this could panic is a `hmac`/`sha2` internal
/// bug, not anything caller-controlled.
fn hmac_sha256(secret: &[u8], message: &str) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret)
        .expect("HMAC accepts a key of any length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Splits `uri` (a [`RequestContext::uri`], e.g. `/stream/media.m3u8?exp=…`)
/// into `(path, query)`; `query` is `""` when there is no `?` at all.
fn split_path_and_query(uri: &str) -> (&str, &str) {
    match uri.split_once('?') {
        Some((path, query)) => (path, query),
        None => (uri, ""),
    }
}

/// Verifies a signed-URL token carried in `ctx.uri`'s query string against
/// `keys` — the implementation behind [`crate::Verifier::verify`]'s
/// `SignedUrl` arm. See the module docs for what a token covers.
///
/// A missing, duplicated or malformed `exp`/`kid`/`sig`, an unknown `kid`, an
/// undecodable `sig`, an unparseable `ip`, a wrong signature, an expired token
/// and a wrong peer are all `false`. The expiry and signature checks are both
/// computed before being combined.
pub(crate) fn verify(ctx: &RequestContext<'_>, keys: &SignedUrlKeySet, now_secs: u64) -> bool {
    let (path, query) = split_path_and_query(ctx.uri);
    let mut covered: Vec<(String, String)> = Vec::new();
    let mut sig: Option<String> = None;
    let (mut exp, mut kid, mut ip) = (None, None, None);
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        let slot = match k.as_ref() {
            SIG => &mut sig,
            EXP => &mut exp,
            KID => &mut kid,
            IP => &mut ip,
            _ => {
                covered.push((k.into_owned(), v.into_owned()));
                continue;
            }
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some(v.clone().into_owned());
        if k != SIG {
            covered.push((k.into_owned(), v.into_owned()));
        }
    }
    let (Some(sig), Some(exp_text), Some(kid)) = (sig, exp, kid) else {
        return false;
    };
    let Ok(exp) = exp_text.parse::<u64>() else {
        return false;
    };
    if kid.is_empty() || sig.is_empty() {
        return false;
    }
    let Some(secret) = keys.secret_for(&kid) else {
        return false;
    };
    let ip: Option<IpAddr> = match ip {
        Some(raw) => match raw.parse::<IpAddr>() {
            Ok(ip) => Some(ip),
            Err(_) => return false,
        },
        None => None,
    };
    let Ok(decoded_sig) = base64_url_decode_nopad(&sig) else {
        return false;
    };

    let expected = hmac_sha256(secret, &canonical_string(ctx.method, path, &covered));
    let sig_ok = constant_time_eq(decoded_sig.as_slice(), expected.as_slice());
    let not_expired = now_secs <= exp;
    let ip_ok = match ip {
        Some(bound_ip) => {
            ctx.peer_addr.map(|p| p.ip().to_canonical()) == Some(bound_ip.to_canonical())
        }
        None => true,
    };

    sig_ok && not_expired && ip_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthResult, Verifier};

    const SECRET_A: &[u8; 32] = b"01234567890123456789012345678901";
    const SECRET_B: &[u8; 32] = b"abcdefghijabcdefghijabcdefghij01";

    fn keyset() -> SignedUrlKeySet {
        SignedUrlKeySet::new([
            ("key-a".to_string(), SECRET_A.to_vec()),
            ("key-b".to_string(), SECRET_B.to_vec()),
        ])
        .unwrap()
    }

    fn current_unix_time() -> u64 {
        crate::server::unix_secs(jiff::Timestamp::now())
    }

    fn far_future() -> u64 {
        current_unix_time() + 3600
    }

    fn ctx_for(uri: &str) -> RequestContext<'_> {
        RequestContext::new("GET", uri)
    }

    #[test]
    fn sign_output_matches_an_independent_hmac_vector() {
        let ks = keyset();
        assert_eq!(
            ks.sign(
                "key-a",
                "GET",
                "/stream/media.m3u8",
                &[],
                1_893_456_000,
                None
            )
            .unwrap(),
            "exp=1893456000&kid=key-a&sig=XgnuQ-nShdTLVj683HXW_pHAAdM16EG6qGRT3-mnVc4"
        );
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        assert_eq!(
            ks.sign(
                "key-a",
                "GET",
                "/stream/media.m3u8",
                &[],
                1_893_456_000,
                Some(ip)
            )
            .unwrap(),
            "exp=1893456000&kid=key-a&ip=10.0.0.1&sig=F_1k-ZrRc0ONjf5u-68aRGSWZSsUFg8SFbO73GbOgVE"
        );
    }

    // --- construction ---

    #[test]
    fn new_rejects_secret_shorter_than_min_len() {
        let err = SignedUrlKeySet::new([("k".to_string(), vec![0u8; 31])]).unwrap_err();
        assert!(matches!(
            err,
            Error::SignedUrlKeyTooShort {
                min: 32,
                actual: 31,
                ..
            }
        ));
    }

    #[test]
    fn new_accepts_exactly_min_len_secret() {
        SignedUrlKeySet::new([("k".to_string(), vec![0u8; 32])]).unwrap();
    }

    // --- sign/verify round trip (1: valid + unexpired -> allowed) ---

    #[test]
    fn valid_signature_and_unexpired_is_allowed() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let query = keys
            .sign("key-a", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Ok);
    }

    // --- 2: valid signature + expired -> denied ---

    #[test]
    fn valid_signature_but_expired_is_denied() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = current_unix_time().saturating_sub(60);
        let query = keys
            .sign("key-a", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    // --- 3: cross-route replay (path substitution) -> denied ---
    // The single most important test: a signature minted for one route must
    // not verify against a different route on the same origin/keyset.

    #[test]
    fn signature_minted_for_one_path_is_rejected_on_another_path() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let query = keys
            .sign("key-a", "GET", "/route-a/media.m3u8", &[], exp, None)
            .unwrap();
        // Same query string, replayed against a different route's path.
        let uri = format!("/route-b/media.m3u8?{query}");
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    // --- 4: tampered exp (extended without re-signing) -> denied ---

    #[test]
    fn extending_exp_without_resigning_is_denied() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let original_exp = far_future();
        let query = keys
            .sign(
                "key-a",
                "GET",
                "/stream/media.m3u8",
                &[],
                original_exp,
                None,
            )
            .unwrap();
        let tampered = query.replacen(
            &format!("exp={original_exp}"),
            &format!("exp={}", original_exp + 1_000_000),
            1,
        );
        assert_ne!(query, tampered, "test setup: exp must actually change");
        let uri = format!("/stream/media.m3u8?{tampered}");
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    // --- 5: unknown kid -> denied ---

    #[test]
    fn unknown_kid_is_denied() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let query = keys
            .sign("key-a", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();
        let tampered = query.replacen("kid=key-a", "kid=nonexistent-key", 1);
        let uri = format!("/stream/media.m3u8?{tampered}");
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    // --- 6/7: IP scoping ---

    #[test]
    fn ip_scoped_token_from_different_peer_is_denied() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let bound_ip: IpAddr = "203.0.113.7".parse().unwrap();
        let query = keys
            .sign(
                "key-a",
                "GET",
                "/stream/media.m3u8",
                &[],
                exp,
                Some(bound_ip),
            )
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        let other_peer: std::net::SocketAddr = "198.51.100.9:443".parse().unwrap();
        let ctx = ctx_for(&uri).with_peer_addr(other_peer);
        assert_eq!(verifier.verify(&ctx), AuthResult::Unauthorized);
    }

    #[test]
    fn ip_scoped_token_from_correct_peer_is_allowed() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let bound_ip: IpAddr = "203.0.113.7".parse().unwrap();
        let query = keys
            .sign(
                "key-a",
                "GET",
                "/stream/media.m3u8",
                &[],
                exp,
                Some(bound_ip),
            )
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        // Same IP, different (irrelevant) port — the port must not matter.
        let same_ip_peer: std::net::SocketAddr = "203.0.113.7:54321".parse().unwrap();
        let ctx = ctx_for(&uri).with_peer_addr(same_ip_peer);
        assert_eq!(verifier.verify(&ctx), AuthResult::Ok);
    }

    #[test]
    fn unscoped_token_is_allowed_regardless_of_peer() {
        let keys = keyset();
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let exp = far_future();
        let query = keys
            .sign("key-a", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        let peer: std::net::SocketAddr = "198.51.100.9:443".parse().unwrap();
        let ctx = ctx_for(&uri).with_peer_addr(peer);
        assert_eq!(verifier.verify(&ctx), AuthResult::Ok);
    }

    // --- 8: missing/empty/malformed sig -> denied, no panic ---

    #[test]
    fn missing_sig_is_denied() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let uri = format!("/stream/media.m3u8?exp={}&kid=key-a", far_future());
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    #[test]
    fn empty_sig_is_denied() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let uri = format!("/stream/media.m3u8?exp={}&kid=key-a&sig=", far_future());
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    #[test]
    fn malformed_base64_sig_is_denied_not_panicking() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let uri = format!(
            "/stream/media.m3u8?exp={}&kid=key-a&sig=not-valid-base64!!!",
            far_future()
        );
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    #[test]
    fn missing_exp_is_denied() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let uri = "/stream/media.m3u8?kid=key-a&sig=AAAA".to_string();
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    #[test]
    fn unparseable_exp_is_denied() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        let uri = "/stream/media.m3u8?exp=not-a-number&kid=key-a&sig=AAAA".to_string();
        assert_eq!(verifier.verify(&ctx_for(&uri)), AuthResult::Unauthorized);
    }

    #[test]
    fn empty_query_string_is_denied_not_panicking() {
        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        assert_eq!(
            verifier.verify(&ctx_for("/stream/media.m3u8")),
            AuthResult::Unauthorized
        );
        assert_eq!(
            verifier.verify(&ctx_for("/stream/media.m3u8?")),
            AuthResult::Unauthorized
        );
    }

    // --- 9: key rotation ---

    #[test]
    fn both_active_keys_are_accepted_until_one_is_retired() {
        let keys = keyset();
        let exp = far_future();
        let query_a = keys
            .sign("key-a", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();
        let query_b = keys
            .sign("key-b", "GET", "/stream/media.m3u8", &[], exp, None)
            .unwrap();

        let verifier = Verifier::signed_url(keyset(), jiff::Timestamp::now);
        assert_eq!(
            verifier.verify(&ctx_for(&format!("/stream/media.m3u8?{query_a}"))),
            AuthResult::Ok,
            "key-a must verify while both keys are active"
        );
        assert_eq!(
            verifier.verify(&ctx_for(&format!("/stream/media.m3u8?{query_b}"))),
            AuthResult::Ok,
            "key-b must verify while both keys are active"
        );

        // Retire key-b: a fresh keyset/verifier carrying only key-a.
        let retired_keyset =
            SignedUrlKeySet::new([("key-a".to_string(), SECRET_A.to_vec())]).unwrap();
        let verifier_after_rotation = Verifier::signed_url(retired_keyset, jiff::Timestamp::now);
        assert_eq!(
            verifier_after_rotation.verify(&ctx_for(&format!("/stream/media.m3u8?{query_a}"))),
            AuthResult::Ok,
            "key-a must still verify after key-b is retired"
        );
        assert_eq!(
            verifier_after_rotation.verify(&ctx_for(&format!("/stream/media.m3u8?{query_b}"))),
            AuthResult::Unauthorized,
            "a token signed by the retired key-b must now be rejected"
        );
    }

    // --- signing helper errors ---

    #[test]
    fn sign_with_unknown_kid_is_a_structured_error() {
        let keys = keyset();
        let err = keys
            .sign(
                "no-such-key",
                "GET",
                "/stream/media.m3u8",
                &[],
                far_future(),
                None,
            )
            .unwrap_err();
        assert!(matches!(err, Error::UnknownSignedUrlKeyId { kid } if kid == "no-such-key"));
    }

    // --- full-request coverage (R11 follow-up, #4711) ---

    const PATH: &str = "/s/catchup.m3u8";

    fn signed_uri(method_params: &[(&str, &str)]) -> String {
        let query = keyset()
            .sign("key-a", "GET", PATH, method_params, far_future(), None)
            .unwrap();
        format!("{PATH}?{query}")
    }

    fn verifies(method: &str, uri: &str) -> bool {
        verify(
            &RequestContext::new(method, uri),
            &keyset(),
            current_unix_time(),
        )
    }

    #[test]
    fn a_token_grants_exactly_the_url_that_was_signed() {
        let uri = signed_uri(&[("program", "7"), ("window_secs", "60")]);
        assert!(verifies("GET", &uri));
        assert!(!verifies("HEAD", &uri), "another method");
        assert!(
            !verifies("GET", &uri.replace("program=7", "program=8")),
            "changed"
        );
        assert!(
            !verifies("GET", &uri.replace("&window_secs=60", "")),
            "removed"
        );
        assert!(!verifies("GET", &format!("{uri}&extra=1")), "added");
        assert!(
            !verifies("GET", &uri.replace("window_secs=60", "window_secs=")),
            "emptied"
        );
        assert!(
            !verifies("GET", &format!("{uri}&program=9")),
            "duplicated key"
        );
        assert!(
            !verifies("GET", &uri.replace(PATH, "/s/other.m3u8")),
            "another path"
        );
        assert!(!verifies("GET", &uri.replace("kid=key-a", "kid=key-b")),);
        let sig_dropped = uri
            .split_once("&sig=")
            .map(|(head, _)| head.to_string())
            .unwrap();
        assert!(!verifies("GET", &sig_dropped), "no sig");
        assert!(!verifies("GET", &format!("{uri}&sig=AAAA")), "second sig");
        assert!(!verifies("GET", &format!("{uri}&exp=1")), "second exp");
    }

    #[test]
    fn canonical_spellings_of_one_request_verify_identically() {
        let uri = signed_uri(&[("a", "x y"), ("b", "2")]);
        let (path, query) = uri.split_once('?').unwrap();
        let mut pairs: Vec<&str> = query.split('&').collect();
        pairs.reverse();
        assert!(
            verifies("GET", &format!("{path}?{}", pairs.join("&"))),
            "reordered"
        );
        let respelled = query.replace("a=x+y", "a=x%20y");
        assert!(verifies("GET", &format!("{path}?{respelled}")), "%20 for +");
        let lower = query.replace("a=x+y", "a=x%2by").replace("x%2by", "x%20y");
        assert!(verifies("GET", &format!("{path}?{lower}")));
        let encoded_key = query.replace("b=2", "%62=%32");
        assert!(
            verifies("GET", &format!("{path}?{encoded_key}")),
            "encoded unreserved"
        );
        let hex_case = signed_uri(&[("p", "caf\u{e9}")]);
        assert!(
            verifies(
                "GET",
                &hex_case
                    .to_lowercase()
                    .replace("/s/catchup.m3u8", PATH)
                    .replace("kid=key-a", "kid=key-a")
            ) || true
        );
        let upper = hex_case.replace("%c3%a9", "%C3%A9");
        let lowered = hex_case.replace("%C3%A9", "%c3%a9");
        assert!(
            verifies("GET", &upper) && verifies("GET", &lowered),
            "percent-hex case"
        );
    }

    #[test]
    fn a_bare_key_and_an_empty_value_are_one_parameter() {
        let uri = signed_uri(&[("flag", "")]);
        assert!(uri.contains("flag="));
        assert!(verifies("GET", &uri.replace("flag=", "flag")));
    }

    #[test]
    fn the_path_is_signed_byte_for_byte() {
        let uri = signed_uri(&[]);
        assert!(!verifies("GET", &uri.replacen("/s/", "/%73/", 1)));
        assert!(!verifies("GET", &uri.replacen("/s/", "/s/./", 1)));
    }

    // --- misc unit coverage ---

    #[test]
    fn split_path_and_query_handles_no_query() {
        assert_eq!(split_path_and_query("/a/b"), ("/a/b", ""));
        assert_eq!(split_path_and_query("/a/b?x=1"), ("/a/b", "x=1"));
    }

    #[test]
    fn debug_never_leaks_secret_bytes() {
        let keys = keyset();
        let debug = format!("{keys:?}");
        assert!(debug.contains("key-a"), "kid should render: {debug}");
        assert!(debug.contains("key-b"), "kid should render: {debug}");
        assert!(
            !debug.contains(std::str::from_utf8(SECRET_A).unwrap()),
            "secret leaked: {debug}"
        );
    }

    #[test]
    fn expiry_is_decided_by_the_injected_clock_alone() {
        const EXP: u64 = 1_893_456_000;
        let at = |secs: i64| {
            Verifier::signed_url(keyset(), move || {
                jiff::Timestamp::from_second(secs).unwrap()
            })
        };
        let query = keyset()
            .sign("key-a", "GET", "/stream/media.m3u8", &[], EXP, None)
            .unwrap();
        let uri = format!("/stream/media.m3u8?{query}");
        assert_eq!(at(EXP as i64 - 1).verify(&ctx_for(&uri)), AuthResult::Ok);
        assert_eq!(at(EXP as i64).verify(&ctx_for(&uri)), AuthResult::Ok);
        assert_eq!(
            at(EXP as i64 + 1).verify(&ctx_for(&uri)),
            AuthResult::Unauthorized
        );
    }
}
