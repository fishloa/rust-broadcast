//! Origin-scoped credentials and challenge handling.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::stage::Instant;
use http::{HeaderMap, StatusCode};

use url::Url;

use crate::parse_challenges;
use crate::{Authenticator, Credentials};

use crate::cookies::CookieJar;

/// Embedded: the RFC 6265 §6.1 minimum jar, one challenge. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_COOKIE_BYTES_EMBEDDED: usize = 4 << 10;
/// Device: a normal user agent's jar.
const AUTH_MAX_COOKIE_BYTES_DEVICE: usize = 8 << 10;
/// Server: cookies carrying a signed session token.
const AUTH_MAX_COOKIE_BYTES_SERVER: usize = 16 << 10;
/// Headend: the widest cookie a proxied origin sees.
const AUTH_MAX_COOKIE_BYTES_HEADEND: usize = 32 << 10;

/// Embedded: the RFC 6265 §6.1 minimum 50 cookies. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_COOKIES_EMBEDDED: usize = 50;
/// Device: a playback site's cookies.
const AUTH_MAX_COOKIES_DEVICE: usize = 100;
/// Server: a few callers' sessions.
const AUTH_MAX_COOKIES_SERVER: usize = 256;
/// Headend: many proxied callers' sessions.
const AUTH_MAX_COOKIES_HEADEND: usize = 1024;

/// Embedded: a short cookie path. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_PATH_BYTES_EMBEDDED: usize = 512;
/// Device: a typical path.
const AUTH_MAX_PATH_BYTES_DEVICE: usize = 1 << 10;
/// Server: a long tenant-scoped path.
const AUTH_MAX_PATH_BYTES_SERVER: usize = 4 << 10;
/// Headend: the longest path a proxy carries.
const AUTH_MAX_PATH_BYTES_HEADEND: usize = 8 << 10;

/// Embedded: a small Cookie header. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_HEADER_BYTES_EMBEDDED: usize = 8 << 10;
/// Device: a normal browser header.
const AUTH_MAX_HEADER_BYTES_DEVICE: usize = 16 << 10;
/// Server: a session-heavy request.
const AUTH_MAX_HEADER_BYTES_SERVER: usize = 64 << 10;
/// Headend: the largest header a proxy admits.
const AUTH_MAX_HEADER_BYTES_HEADEND: usize = 256 << 10;

/// Embedded: four challenges, room for Basic and Digest variants. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_CHALLENGES_EMBEDDED: usize = 4;
/// Device: Basic plus Digest.
const AUTH_MAX_CHALLENGES_DEVICE: usize = 8;
/// Server: several schemes on one endpoint.
const AUTH_MAX_CHALLENGES_SERVER: usize = 16;
/// Headend: every challenge a proxy forwards.
const AUTH_MAX_CHALLENGES_HEADEND: usize = 32;

/// The numbers an [`AuthState`] needs, all chosen by the caller: the cookie
/// jar's bounds (RFC 6265 §6.1 asks for at least 4096 bytes per cookie and 50
/// cookies per domain; a user agent may hold more) and how many
/// `WWW-Authenticate` challenges one response may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthLimits {
    /// Largest accepted cookie, name plus value, in bytes.
    pub max_cookie_bytes: usize,
    /// Most cookies kept; the oldest is dropped past it.
    pub max_cookies: usize,
    /// Longest accepted cookie `Path`, in bytes.
    pub max_path_bytes: usize,
    /// Longest `Cookie` request header built, in bytes.
    pub max_header_bytes: usize,
    /// Most challenges read from one response; the rest are ignored.
    pub max_challenges: usize,
}

impl AuthLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_cookie_bytes: profile.select(
                AUTH_MAX_COOKIE_BYTES_EMBEDDED,
                AUTH_MAX_COOKIE_BYTES_DEVICE,
                AUTH_MAX_COOKIE_BYTES_SERVER,
                AUTH_MAX_COOKIE_BYTES_HEADEND,
            ),
            max_cookies: profile.select(
                AUTH_MAX_COOKIES_EMBEDDED,
                AUTH_MAX_COOKIES_DEVICE,
                AUTH_MAX_COOKIES_SERVER,
                AUTH_MAX_COOKIES_HEADEND,
            ),
            max_path_bytes: profile.select(
                AUTH_MAX_PATH_BYTES_EMBEDDED,
                AUTH_MAX_PATH_BYTES_DEVICE,
                AUTH_MAX_PATH_BYTES_SERVER,
                AUTH_MAX_PATH_BYTES_HEADEND,
            ),
            max_header_bytes: profile.select(
                AUTH_MAX_HEADER_BYTES_EMBEDDED,
                AUTH_MAX_HEADER_BYTES_DEVICE,
                AUTH_MAX_HEADER_BYTES_SERVER,
                AUTH_MAX_HEADER_BYTES_HEADEND,
            ),
            max_challenges: profile.select(
                AUTH_MAX_CHALLENGES_EMBEDDED,
                AUTH_MAX_CHALLENGES_DEVICE,
                AUTH_MAX_CHALLENGES_SERVER,
                AUTH_MAX_CHALLENGES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_cookie_bytes`].
    #[must_use]
    pub fn with_max_cookie_bytes(mut self, max_cookie_bytes: usize) -> Self {
        self.max_cookie_bytes = max_cookie_bytes;
        self
    }

    /// Replace [`Self::max_cookies`].
    #[must_use]
    pub fn with_max_cookies(mut self, max_cookies: usize) -> Self {
        self.max_cookies = max_cookies;
        self
    }

    /// Replace [`Self::max_path_bytes`].
    #[must_use]
    pub fn with_max_path_bytes(mut self, max_path_bytes: usize) -> Self {
        self.max_path_bytes = max_path_bytes;
        self
    }

    /// Replace [`Self::max_header_bytes`].
    #[must_use]
    pub fn with_max_header_bytes(mut self, max_header_bytes: usize) -> Self {
        self.max_header_bytes = max_header_bytes;
        self
    }

    /// Replace [`Self::max_challenges`].
    #[must_use]
    pub fn with_max_challenges(mut self, max_challenges: usize) -> Self {
        self.max_challenges = max_challenges;
        self
    }
}

#[cfg(test)]
pub(crate) const TEST_LIMITS: AuthLimits = AuthLimits {
    max_cookie_bytes: 4096,
    max_cookies: 50,
    max_path_bytes: 1024,
    max_header_bytes: 16 * 1024,
    max_challenges: 16,
};

const COOKIE: &str = "Cookie";
const AUTHORIZATION: &str = "Authorization";
const PROXY_AUTHORIZATION: &str = "Proxy-Authorization";
const WWW_AUTHENTICATE: &str = "www-authenticate";
const PROXY_AUTHENTICATE: &str = "proxy-authenticate";
const CHALLENGE_SEPARATOR: &str = ", ";
const BEARER_CHALLENGE: &str = "Bearer";
const PREEMPTIVE_BASIC_CHALLENGE: &str = "Basic realm=\"\"";

fn is_reserved_header(name: &str) -> bool {
    const RESERVED: [&str; 7] = [
        "authorization",
        "cookie",
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "range",
    ];
    RESERVED.iter().any(|r| name.eq_ignore_ascii_case(r))
}

fn authenticator_for(lines: &[String], creds: &Credentials) -> Option<Authenticator> {
    let combined = lines.join(CHALLENGE_SEPARATOR);
    Authenticator::from_challenge(&combined, creds.clone())
        .ok()
        .or_else(|| {
            lines
                .iter()
                .find_map(|line| Authenticator::from_challenge(line, creds.clone()).ok())
        })
}

/// Result of handling a 401/407.
#[derive(Debug)]
#[non_exhaustive]
pub enum AuthDecision {
    /// Replay the request with credentials.
    Replay,
    /// Replay the request after a `stale=true` re-challenge; the caller must mark the request
    /// lineage so a second stale answer is rejected instead of replayed again.
    ReplayStale,
    /// Wait for credentials.
    Wait(Vec<AuthEvent>),
}

/// Payload of [`AuthEvent::AuthRequired`], boxed to keep the enum small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequiredData {
    /// Scheme.
    pub scheme: crate::Scheme,
    /// Realm.
    pub realm: Option<String>,
    /// Origin.
    pub origin: Url,
    /// Resource metadata.
    pub resource_metadata: Option<Url>,
}

/// Event emitted by [`AuthState::handle_unauthorized`] when it cannot replay on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthEvent {
    /// Credentials are required from the host.
    AuthRequired(Box<AuthRequiredData>),
    /// Credentials were rejected.
    AuthRejected {
        /// HTTP status.
        status: StatusCode,
    },
    /// Waiting for credentials.
    StatusWaitingForCredentials,
}

/// Whether a request's headers carry credentials for the origin or for a proxy.
pub fn carries_credentials(headers: &HeaderMap) -> bool {
    const AUTHORIZATION: &str = "Authorization";
    const PROXY_AUTHORIZATION: &str = "Proxy-Authorization";
    headers.contains_key(AUTHORIZATION) || headers.contains_key(PROXY_AUTHORIZATION)
}

/// A read handle on one [`AuthState`]'s cookie jar, kept by the caller that
/// hands the state to a fetch; see [`AuthState::cookie_watch`].
#[derive(Clone)]
pub struct CookieWatch {
    jar: CookieJar,
}

impl CookieWatch {
    /// The cookies this watch sees, as `(name, value)`.
    pub fn cookies(&self, now: Instant) -> Vec<(String, String)> {
        self.jar.export(now.as_micros())
    }
}

impl core::fmt::Debug for CookieWatch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CookieWatch")
            .field("jar", &self.jar)
            .finish()
    }
}

/// Origin-scoped auth state.
pub struct AuthState {
    origin: Url,
    extra_headers: Vec<(String, String)>,
    credentials: Option<Credentials>,
    authenticator: Option<Authenticator>,
    last_challenge: Option<String>,
    proxy: bool,
    waiting: bool,
    jar: CookieJar,
    max_challenges: usize,
}

/// Clones the origin, extra headers, credentials and last challenge, and shares the cookie jar.
///
/// The jar is shared rather than copied (RFC 6265 §5.3: a user agent's cookie
/// store is per session, not per request), so a request made on a clone
/// receives the session's cookies and the cookies it is answered with are the
/// session's. The negotiated authenticator is not carried over: the clone's
/// request negotiates its own, which is what keeps a stale `nc` from being
/// replayed on a parallel request.
impl Clone for AuthState {
    fn clone(&self) -> Self {
        Self {
            origin: self.origin.clone(),
            extra_headers: self.extra_headers.clone(),
            credentials: self.credentials.clone(),
            authenticator: None,
            last_challenge: self.last_challenge.clone(),
            proxy: self.proxy,
            waiting: self.waiting,
            jar: self.jar.clone(),
            max_challenges: self.max_challenges,
        }
    }
}

impl AuthState {
    /// Create auth state.
    pub fn new(origin: Url, extra_headers: Vec<(String, String)>, limits: AuthLimits) -> Self {
        let jar = CookieJar::new(&origin, limits);
        Self {
            origin,
            extra_headers,
            credentials: None,
            authenticator: None,
            last_challenge: None,
            proxy: false,
            waiting: false,
            jar,
            max_challenges: limits.max_challenges,
        }
    }

    /// Seed the jar with cookies sent to the origin on path `/`.
    pub fn seed_cookies(&mut self, cookies: &[(String, String)]) {
        self.jar.seed(cookies);
    }

    /// Store the `Set-Cookie` lines of a response; ignored unless the response is from the origin.
    pub fn receive_cookies(&mut self, url: &Url, headers: &HeaderMap, now: Instant) {
        self.jar.receive(url, headers, now.as_micros());
    }

    /// Live cookies as `(name, value)` for persistence.
    pub fn cookies(&self, now: Instant) -> Vec<(String, String)> {
        self.jar.export(now.as_micros())
    }

    /// Origin.
    pub fn origin(&self) -> &Url {
        &self.origin
    }

    /// The configured credentials.
    pub fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    /// Waiting flag.
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// Set credentials; returns whether it was waiting.
    pub fn set_credentials(&mut self, creds: Credentials) -> bool {
        let was_waiting = self.waiting;
        self.authenticator = match (&creds, &self.last_challenge) {
            (Credentials::Bearer { .. }, _) | (_, None) => None,
            (_, Some(line)) => Authenticator::from_challenge(line, creds.clone()).ok(),
        };
        self.credentials = Some(creds);
        self.waiting = false;
        was_waiting
    }

    /// A second handle on this state's cookie jar.
    ///
    /// A caller that hands its state to a fetch (multimux's pull sources do,
    /// one task per request) can keep this and read what the fetch has been
    /// answered with while it runs, or take the `now_us` an expiry needs.
    pub fn cookie_watch(&self) -> CookieWatch {
        CookieWatch {
            jar: self.jar.clone(),
        }
    }

    /// Whether a Digest/Basic authenticator has been negotiated, so a request
    /// built now would carry an `Authorization` header.
    pub fn is_authenticated(&self) -> bool {
        self.authenticator.is_some()
    }

    /// Arms `Credentials::Basic` so [`request_headers`](Self::request_headers) sends it on the first
    /// request without waiting for a `401` (RFC 7617 permits preemptive Basic). A no-op for any
    /// other credential, or when an authenticator is already negotiated.
    pub fn preauthorize_basic(&mut self) {
        if self.authenticator.is_some() {
            return;
        }
        if let Some(creds @ Credentials::Basic { .. }) = &self.credentials {
            self.authenticator =
                Authenticator::from_challenge(PREEMPTIVE_BASIC_CHALLENGE, creds.clone()).ok();
        }
    }

    /// The `Authorization` value for `ctx` under the negotiated scheme, or
    /// `None` when none is negotiated yet (a `Digest` credential before its
    /// first challenge). `Bearer` credentials are always answerable.
    ///
    /// Unlike [`request_headers`](Self::request_headers) it signs the caller's own method, target
    /// and body, and reports a header that cannot be built instead of leaving it out.
    ///
    /// # Errors
    /// [`crate::Error`] when the negotiated authenticator cannot build the value (an unusable
    /// bearer token, say).
    pub fn authorization(
        &mut self,
        ctx: &crate::RequestContext<'_>,
    ) -> crate::Result<Option<String>> {
        if self.authenticator.is_none()
            && let Some(creds @ Credentials::Bearer { .. }) = &self.credentials
        {
            self.authenticator = Some(Authenticator::from_challenge(
                BEARER_CHALLENGE,
                creds.clone(),
            )?);
        }
        self.authenticator
            .as_mut()
            .map(|authenticator| authenticator.authorization(ctx))
            .transpose()
    }

    /// Request headers for a URL.
    pub fn request_headers(&mut self, url: &Url, now: Instant) -> Vec<(String, String)> {
        let now_us = now.as_micros();
        let same_origin = broadcast_net::url_ref::same_origin(url, &self.origin);
        let mut headers: Vec<(String, String)> = if same_origin {
            self.extra_headers
                .iter()
                .filter(|(k, _)| !is_reserved_header(k))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        if let Some(cookie) = self.jar.header_for(url, now_us) {
            headers.push((COOKIE.to_string(), cookie));
        }
        let name = if self.proxy {
            PROXY_AUTHORIZATION
        } else {
            AUTHORIZATION
        };
        if let Some(creds) = self.credentials.as_ref().filter(|_| same_origin) {
            match creds {
                Credentials::Bearer { token } => {
                    headers.push((name.to_string(), format!("Bearer {token}")));
                }
                Credentials::Basic { .. }
                | Credentials::Digest { .. }
                | Credentials::Password { .. } => {
                    if let Some(auth) = &mut self.authenticator {
                        let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
                        let ctx = crate::RequestContext::new("GET", target);
                        if let Ok(val) = auth.authorization(&ctx) {
                            headers.push((name.to_string(), val));
                        }
                    }
                }
            }
        }
        headers
    }

    /// Handle 401/407. `stale_replayed` is whether this request lineage already got one stale
    /// replay.
    pub fn handle_unauthorized(
        &mut self,
        status: StatusCode,
        headers: &HeaderMap,
        had_auth: bool,
        stale_replayed: bool,
    ) -> AuthDecision {
        self.proxy = status == StatusCode::PROXY_AUTHENTICATION_REQUIRED;
        let preferred = if self.proxy {
            PROXY_AUTHENTICATE
        } else {
            WWW_AUTHENTICATE
        };
        let select = |wanted: &[&str]| -> Vec<String> {
            headers
                .iter()
                .filter(|(k, _)| wanted.iter().any(|w| k.as_str().eq_ignore_ascii_case(w)))
                .filter_map(|(_, v)| v.to_str().ok().map(String::from))
                .collect::<Vec<String>>()
        };
        let mut challenge_lines = select(&[preferred]);
        if challenge_lines.is_empty() {
            challenge_lines = select(&[WWW_AUTHENTICATE, PROXY_AUTHENTICATE]);
        }

        let max_challenges = self.max_challenges;
        let challenges: Vec<crate::Challenge> = challenge_lines
            .iter()
            .flat_map(|l| parse_challenges(&[l.as_str()], max_challenges).challenges)
            .collect();

        if !challenge_lines.is_empty() {
            self.last_challenge = Some(challenge_lines.join(CHALLENGE_SEPARATOR));
        }

        let stale = challenges.iter().any(crate::Challenge::is_stale);

        // No credentials configured: ask the host for them.
        if self.credentials.is_none() {
            let chosen = challenges
                .iter()
                .find(|c| c.resource_metadata.is_some())
                .or_else(|| challenges.first());
            let scheme = chosen
                .map(|c| c.scheme.clone())
                .unwrap_or(crate::Scheme::Bearer);
            let realm = chosen.and_then(|c| c.realm.clone());
            let resource_metadata = chosen.and_then(|c| c.resource_metadata.clone());
            self.waiting = true;
            self.authenticator = None;
            return AuthDecision::Wait(vec![
                AuthEvent::AuthRequired(Box::new(AuthRequiredData {
                    scheme,
                    realm,
                    origin: self.origin.clone(),
                    resource_metadata,
                })),
                AuthEvent::StatusWaitingForCredentials,
            ]);
        }

        // Credentials present but rejected (not a stale re-challenge, or a second one): wait.
        if had_auth && (!stale || stale_replayed) {
            self.waiting = true;
            self.authenticator = None;
            return AuthDecision::Wait(vec![
                AuthEvent::AuthRejected { status },
                AuthEvent::StatusWaitingForCredentials,
            ]);
        }

        // First (unauthenticated) 401 or stale re-challenge: build authenticator
        // and replay once.
        if let Some(creds) = self.credentials.as_ref()
            && let Some(auth) = authenticator_for(&challenge_lines, creds)
        {
            self.authenticator = Some(auth);
            self.waiting = false;
            return if had_auth && stale {
                AuthDecision::ReplayStale
            } else {
                AuthDecision::Replay
            };
        }
        self.waiting = true;
        self.authenticator = None;
        AuthDecision::Wait(vec![
            AuthEvent::AuthRejected { status },
            AuthEvent::StatusWaitingForCredentials,
        ])
    }
}

impl core::fmt::Debug for AuthState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AuthState")
            .field("origin", &self.origin)
            .field("waiting", &self.waiting)
            .field("has_credentials", &self.credentials.is_some())
            .field("has_authenticator", &self.authenticator.is_some())
            .field("jar", &self.jar)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    #[test]
    fn authorization_signs_the_callers_request_once_a_scheme_is_negotiated() {
        let origin = Url::parse("http://example/live").unwrap();
        let ctx = crate::RequestContext::new("POST", "/live");
        let mut bearer = AuthState::new(origin.clone(), vec![], TEST_LIMITS);
        bearer.set_credentials(Credentials::bearer("tok"));
        assert_eq!(
            bearer.authorization(&ctx).unwrap().as_deref(),
            Some("Bearer tok")
        );

        let mut basic = AuthState::new(origin.clone(), vec![], TEST_LIMITS);
        basic.set_credentials(Credentials::Basic {
            username: "a".into(),
            password: "b".into(),
        });
        assert_eq!(basic.authorization(&ctx).unwrap(), None);
        basic.preauthorize_basic();
        assert_eq!(
            basic.authorization(&ctx).unwrap().as_deref(),
            Some("Basic YTpi")
        );
    }

    #[test]
    fn origin_scoped_request_headers() {
        let origin = Url::parse("http://example/live.ts").unwrap();
        let mut auth = AuthState::new(origin.clone(), vec![], TEST_LIMITS);
        auth.set_credentials(Credentials::bearer("secret-token"));
        let same = Url::parse("http://example/other.ts").unwrap();
        let h = auth.request_headers(&same, Instant::from_micros(0));
        assert!(h.iter().any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer secret-token"));
        let other = Url::parse("http://other.example/live.ts").unwrap();
        let h2 = auth.request_headers(&other, Instant::from_micros(0));
        assert!(
            !h2.iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn basic_is_sent_on_the_first_request_only_to_its_origin_once_preauthorized() {
        let origin = Url::parse("http://example/live.ts").unwrap();
        let mut auth = AuthState::new(origin.clone(), vec![], TEST_LIMITS);
        auth.set_credentials(Credentials::Basic {
            username: "user".into(),
            password: "pass".into(),
        });
        let authorization = |h: Vec<(String, String)>| {
            h.into_iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v)
        };
        assert_eq!(
            authorization(auth.request_headers(&origin, Instant::from_micros(0))),
            None
        );
        auth.preauthorize_basic();
        assert_eq!(
            authorization(auth.request_headers(&origin, Instant::from_micros(0))).as_deref(),
            Some("Basic dXNlcjpwYXNz")
        );
        let other = Url::parse("http://other.example/live.ts").unwrap();
        assert_eq!(
            authorization(auth.request_headers(&other, Instant::from_micros(0))),
            None
        );
    }

    #[test]
    fn clone_keeps_credentials_but_not_the_negotiated_authenticator() {
        let origin = Url::parse("http://example/live.ts").unwrap();
        let mut auth = AuthState::new(origin.clone(), vec![], TEST_LIMITS);
        auth.set_credentials(Credentials::Basic {
            username: "user".into(),
            password: "pass".into(),
        });
        auth.preauthorize_basic();
        let mut copy = auth.clone();
        assert_eq!(copy.credentials(), auth.credentials());
        assert!(
            copy.request_headers(&origin, Instant::from_micros(0))
                .iter()
                .all(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn auth_state_debug_redacts() {
        let origin = Url::parse("http://example/live.ts").unwrap();
        let mut auth = AuthState::new(
            origin,
            vec![("X-Api-Key".to_string(), "HEADERSECRET".to_string())],
            TEST_LIMITS,
        );
        auth.set_credentials(Credentials::bearer("supersecret-token"));
        let dbg = format!("{:?}", auth);
        assert!(!dbg.contains("supersecret-token"));
        assert!(!dbg.contains("HEADERSECRET"));
    }

    #[test]
    fn extra_headers_never_override_auth_state() {
        let origin = Url::parse("http://example/live.ts").unwrap();
        let mut auth = AuthState::new(
            origin.clone(),
            vec![
                ("Cookie".to_string(), "injected=1".to_string()),
                ("authorization".to_string(), "Bearer evil".to_string()),
                ("X-Keep".to_string(), "1".to_string()),
            ],
            TEST_LIMITS,
        );
        auth.seed_cookies(&[("sid".to_string(), "real".to_string())]);
        auth.set_credentials(Credentials::bearer("tok"));
        let headers = auth.request_headers(&origin, Instant::from_micros(0));
        let named = |n: &str| -> Vec<&str> {
            headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case(n))
                .map(|(_, v)| v.as_str())
                .collect()
        };
        assert_eq!(named("cookie"), vec!["sid=real"]);
        assert_eq!(named("authorization"), vec!["Bearer tok"]);
        assert_eq!(named("x-keep"), vec!["1"]);

        let mut no_creds = AuthState::new(
            origin.clone(),
            vec![("Authorization".to_string(), "Bearer evil".to_string())],
            TEST_LIMITS,
        );
        assert!(
            no_creds
                .request_headers(&origin, Instant::from_micros(0))
                .iter()
                .all(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn auth_presets_pin_every_server_field_as_a_literal() {
        use broadcast_core::Profile;
        let l = AuthLimits::for_profile(Profile::Server);
        assert_eq!(l.max_cookie_bytes, 16 * 1024);
        assert_eq!(l.max_cookies, 256);
        assert_eq!(l.max_path_bytes, 4 * 1024);
        assert_eq!(l.max_header_bytes, 64 * 1024);
        assert_eq!(l.max_challenges, 16);
    }

    #[test]
    fn auth_presets_pin_every_headend_field_as_a_literal() {
        use broadcast_core::Profile;
        let l = AuthLimits::for_profile(Profile::Headend);
        assert_eq!(l.max_cookie_bytes, 32 * 1024);
        assert_eq!(l.max_cookies, 1024);
        assert_eq!(l.max_path_bytes, 8 * 1024);
        assert_eq!(l.max_header_bytes, 256 * 1024);
        assert_eq!(l.max_challenges, 32);
    }

    #[test]
    fn auth_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let values = Profile::ALL.map(|p| {
            let l = AuthLimits::for_profile(p);
            [
                l.max_cookie_bytes,
                l.max_cookies,
                l.max_path_bytes,
                l.max_header_bytes,
                l.max_challenges,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
