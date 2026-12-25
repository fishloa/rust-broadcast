//! Stateful challenge->response computation across a session.

use headers::{Authorization, Header};
use http_auth::{ChallengeParser, DigestClient, PasswordClient, PasswordParams};
use md5::Digest as _;

use crate::credentials::Credentials;
use crate::error::{Error, HttpAuthError, Result};
use crate::request::RequestContext;

/// Per-scheme state an [`Authenticator`] carries between calls.
///
/// Basic/Digest need the negotiated [`PasswordClient`] kept alive so Digest's
/// `nc` (nonce count) advances correctly across successive requests in the
/// same session (RFC 7616 §3.3); Bearer is stateless.
enum SchemeState {
    Password(PasswordClient),
    Bearer,
}

/// Negotiates a challenge once, then answers every subsequent request in the
/// session (RFC 7235 `WWW-Authenticate`/`Authorization`; RFC 2326 §16 for
/// RTSP; RFC 6750 for Bearer).
///
/// Construct with [`Authenticator::from_challenge`] on the first `401`/`407`,
/// then call [`Authenticator::authorization`] for every outgoing request —
/// including the immediate retry. Call `from_challenge` again if the server
/// re-challenges with a fresh nonce (`stale=true`) to pick it up.
pub struct Authenticator {
    credentials: Credentials,
    state: SchemeState,
}

/// A Digest hash algorithm (RFC 7616 §3.3), ordered weakest to strongest, for the floor a caller
/// sets on what it will answer ([`Authenticator::from_challenge_with_floor`]).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DigestAlgorithm {
    /// `MD5`.
    Md5,
    /// `SHA-256`.
    Sha256,
    /// `SHA-512-256`.
    Sha512Trunc256,
}

impl DigestAlgorithm {
    /// The registered algorithm token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha256 => "SHA-256",
            Self::Sha512Trunc256 => "SHA-512-256",
        }
    }

    fn of(client: &DigestClient) -> Option<Self> {
        match client.algorithm() {
            http_auth::digest::Algorithm::Md5 => Some(Self::Md5),
            http_auth::digest::Algorithm::Sha256 => Some(Self::Sha256),
            http_auth::digest::Algorithm::Sha512Trunc256 => Some(Self::Sha512Trunc256),
            _ => None,
        }
    }
}

broadcast_core::impl_spec_display!(DigestAlgorithm);

impl Authenticator {
    /// Builds an authenticator from a `WWW-Authenticate` challenge value and
    /// the caller's credentials, answering any Digest algorithm.
    ///
    /// The caller's [`Credentials`] variant pins the wire scheme and the server's challenge never
    /// overrides it: `Basic` answers only a Basic challenge, `Digest` only a Digest one,
    /// `Password` either (Digest preferred). Among several Digest challenges the strongest
    /// algorithm wins. A Bearer token needs no challenge round-trip (RFC 6750), so the challenge
    /// is not inspected.
    ///
    /// # Errors
    /// [`Error::ChallengeParse`] for an unparsable challenge, and [`Error::SchemeNotOffered`]
    /// when the challenge offers no scheme the credentials allow.
    pub fn from_challenge(www_authenticate: &str, credentials: Credentials) -> Result<Self> {
        Self::from_challenge_with_floor(www_authenticate, credentials, DigestAlgorithm::Md5)
    }

    /// As [`Self::from_challenge`], refusing any Digest challenge whose algorithm is below
    /// `floor`: a server cannot talk the caller down to a weaker hash.
    ///
    /// # Errors
    /// As [`Self::from_challenge`]; [`Error::SchemeNotOffered`] also when every Digest challenge
    /// is below `floor`.
    pub fn from_challenge_with_floor(
        www_authenticate: &str,
        credentials: Credentials,
        floor: DigestAlgorithm,
    ) -> Result<Self> {
        let state = match &credentials {
            Credentials::Bearer { .. } => SchemeState::Bearer,
            Credentials::Basic { .. }
            | Credentials::Digest { .. }
            | Credentials::Password { .. } => {
                SchemeState::Password(choose_client(www_authenticate, &credentials, floor)?)
            }
        };
        Ok(Authenticator { credentials, state })
    }

    /// Computes the `Authorization` header value for `ctx`.
    ///
    /// For Basic/Digest this advances the Digest nonce count on every call
    /// (RFC 7616 §3.3); for Bearer it always returns `Bearer <token>` (RFC
    /// 6750).
    pub fn authorization(&mut self, ctx: &RequestContext<'_>) -> Result<String> {
        match &mut self.state {
            SchemeState::Bearer => {
                let Credentials::Bearer { token } = &self.credentials else {
                    unreachable!("SchemeState::Bearer only paired with Credentials::Bearer")
                };
                let typed = Authorization::bearer(token).map_err(|_| Error::InvalidBearerToken)?;
                let mut values: Vec<headers::HeaderValue> = Vec::with_capacity(1);
                typed.encode(&mut values);
                values
                    .first()
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
                    .ok_or(Error::InvalidBearerToken)
            }
            SchemeState::Password(client) => {
                let (username, password) = self
                    .credentials
                    .username_password()
                    .expect("SchemeState::Password only paired with Basic/Digest credentials");
                let body_hash = digest_body_hash(client, ctx.body);
                client
                    .respond(&PasswordParams {
                        username,
                        password,
                        uri: ctx.uri,
                        method: ctx.method,
                        body: body_hash.as_deref().map(str::as_bytes),
                    })
                    .map_err(|e| Error::ResponseCompute(HttpAuthError::new(e)))
            }
        }
    }
}

/// What `http-auth` must be given as the "body" so that its response is RFC 7616 §3.4.3's.
///
/// `http-auth` 0.1 takes `qop=auth-int` whenever it is given a body and the server offers it, and
/// then hashes the body bytes it was given where the RFC wants `H(entity-body)` inside `H(A2)`
/// (an empty body included, so even a bodyless request was refused). So: `None` (it answers
/// `auth`) whenever the server offers `auth`; when only `auth-int` is offered, the lower-case hex
/// of `H(entity-body)` (an absent body is empty), which `http-auth` then hashes into `A2` as the
/// RFC writes it.
fn digest_body_hash(client: &PasswordClient, body: Option<&[u8]>) -> Option<String> {
    let PasswordClient::Digest(digest) = client else {
        return None;
    };
    if digest.qop() & http_auth::digest::Qop::Auth {
        return None;
    }
    let body = body.unwrap_or_default();
    let hash = match DigestAlgorithm::of(digest)? {
        DigestAlgorithm::Md5 => md5::Md5::digest(body).to_vec(),
        DigestAlgorithm::Sha256 => sha2::Sha256::digest(body).to_vec(),
        DigestAlgorithm::Sha512Trunc256 => sha2::Sha512_256::digest(body).to_vec(),
    };
    Some(broadcast_common::hex::hex_encode(&hash))
}

fn choose_client(
    www_authenticate: &str,
    credentials: &Credentials,
    floor: DigestAlgorithm,
) -> Result<PasswordClient> {
    let (allows_basic, allows_digest) = match credentials {
        Credentials::Basic { .. } => (true, false),
        Credentials::Digest { .. } => (false, true),
        Credentials::Password { .. } | Credentials::Bearer { .. } => (true, true),
    };
    let mut basic: Option<PasswordClient> = None;
    let mut digest: Option<(DigestAlgorithm, PasswordClient)> = None;
    let mut parse_error = None;
    for challenge in ChallengeParser::new(www_authenticate) {
        let challenge = match challenge {
            Ok(challenge) => challenge,
            Err(e) => {
                parse_error.get_or_insert_with(|| e.to_string());
                break;
            }
        };
        let is_digest = challenge.scheme.eq_ignore_ascii_case("Digest");
        let is_basic = challenge.scheme.eq_ignore_ascii_case("Basic");
        if !(is_digest && allows_digest || is_basic && allows_basic) {
            continue;
        }
        let client = match PasswordClient::try_from(&challenge) {
            Ok(client) => client,
            Err(e) => {
                parse_error.get_or_insert(e);
                continue;
            }
        };
        match &client {
            PasswordClient::Digest(inner) => {
                let Some(algorithm) = DigestAlgorithm::of(inner).filter(|a| *a >= floor) else {
                    continue;
                };
                if digest.as_ref().is_none_or(|(best, _)| algorithm > *best) {
                    digest = Some((algorithm, client));
                }
            }
            PasswordClient::Basic(_) => {
                basic.get_or_insert(client);
            }
            _ => {}
        }
    }
    if let Some((_, client)) = digest {
        return Ok(client);
    }
    if let Some(client) = basic {
        return Ok(client);
    }
    match parse_error {
        Some(message) => Err(Error::ChallengeParse(HttpAuthError::new(message))),
        None => Err(Error::SchemeNotOffered),
    }
}

impl core::fmt::Debug for Authenticator {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // PasswordClient is not Debug; avoid leaking the password/token too.
        let scheme = match &self.credentials {
            Credentials::Basic { .. } => "Basic",
            Credentials::Digest { .. } => "Digest",
            Credentials::Password { .. } => "Password",
            Credentials::Bearer { .. } => "Bearer",
        };
        f.debug_struct("Authenticator")
            .field("scheme", &scheme)
            .finish_non_exhaustive()
    }
}

/// One-shot challenge->response: computes the `Authorization` value for a
/// single request without keeping an [`Authenticator`] around.
///
/// Prefer [`Authenticator`] when the same credentials answer multiple
/// requests in one session (Digest's `nc` must advance) — this is a thin
/// convenience over `Authenticator::from_challenge(..)?.authorization(..)`.
pub fn respond(
    www_authenticate: &str,
    ctx: &RequestContext<'_>,
    credentials: Credentials,
) -> Result<String> {
    Authenticator::from_challenge(www_authenticate, credentials)?.authorization(ctx)
}
