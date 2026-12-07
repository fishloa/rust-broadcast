//! Request building and established-session response classification shared by
//! the WHIP client and the WHEP player (RFC 9725 §4.3, draft-ietf-wish-whep):
//! both PATCH trickle-ICE fragments and ICE restarts with `If-Match`, DELETE
//! to terminate, and answer a response by the request actually in flight.
//! Every `Authorization` header is computed by `broadcast_auth`: `Basic`
//! (RFC 7617) and `Bearer` (RFC 6750) pre-emptively, `Digest` (RFC 7616) only
//! in answer to a `401` challenge (RFC 9110 §11.6.1).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use broadcast_auth::{AuthDecision, AuthLimits, AuthState, Credentials, RequestContext, Scheme};
use headers::{HeaderMapExt, IfMatch};
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::Error;
use crate::error::AuthFailure;
use crate::http_util::{self, HttpRequest, HttpResponse};

const AUTHORIZATION: &str = "Authorization";

/// The kind of request awaiting a response (audit run-09 W21): status/`ETag`
/// alone cannot tell a trickle-ICE ack apart from an ICE-restart answer (both
/// are `PATCH`, both can legally come back `200` with an `ETag`) or a `DELETE`
/// ack from a trickle ack (both can legally come back with no body and no
/// `ETag`). Tracking which request is actually in flight removes the
/// ambiguity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingRequest {
    Offer,
    CounterAnswer,
    Trickle,
    IceRestart,
    Delete,
}

/// A request awaiting its response, kept without credentials so a `401` can be
/// answered by replaying it once.
struct InFlight {
    kind: PendingRequest,
    request: HttpRequest,
    replays: u32,
    authed: bool,
}

/// Embedded: one silent re-authentication. Provisional until measured (#4834): a WHIP/WHEP session would exercise it.
const AUTH_MAX_REPLAYS_EMBEDDED: u32 = 1;
/// Device: one challenge and one stale refresh.
const AUTH_MAX_REPLAYS_DEVICE: u32 = 2;
/// Server: a few stale refreshes.
const AUTH_MAX_REPLAYS_SERVER: u32 = 4;
/// Headend: the full stale refresh budget.
const AUTH_MAX_REPLAYS_HEADEND: u32 = 8;

/// What bounds the answering of a `401`, all chosen by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AuthBounds {
    /// The most times one request is replayed with credentials; a `401` to a
    /// request already replayed that often is [`AuthFailure::Rejected`].
    pub max_replays: u32,
    /// The bounds of the shared [`broadcast_auth::AuthState`].
    pub limits: AuthLimits,
}

impl AuthBounds {
    /// The [`broadcast_core::Profile`] preset: every number is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_replays: profile.select(
                AUTH_MAX_REPLAYS_EMBEDDED,
                AUTH_MAX_REPLAYS_DEVICE,
                AUTH_MAX_REPLAYS_SERVER,
                AUTH_MAX_REPLAYS_HEADEND,
            ),
            limits: AuthLimits::for_profile(profile),
        }
    }

    /// Replace [`Self::max_replays`].
    #[must_use]
    pub const fn with_max_replays(mut self, max_replays: u32) -> Self {
        self.max_replays = max_replays;
        self
    }

    /// Replace [`Self::limits`].
    #[must_use]
    pub const fn with_limits(mut self, limits: AuthLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// The request-building state a WHIP client and a WHEP player share: the
/// endpoint, the bound credentials, the authenticator answering for them and
/// the requests awaiting a response, oldest first (responses arrive in request
/// order).
pub(crate) struct SessionCore {
    endpoint_url: url::Url,
    auth: AuthState,
    max_replays: u32,
    pending: VecDeque<InFlight>,
}

impl SessionCore {
    pub(crate) fn new(
        endpoint_url: url::Url,
        credentials: Option<Credentials>,
        bounds: AuthBounds,
    ) -> Self {
        let mut auth = AuthState::new(endpoint_url.clone(), Vec::new(), bounds.limits);
        if let Some(credentials) = credentials {
            auth.set_credentials(credentials);
            auth.preauthorize_basic();
        }
        Self {
            endpoint_url,
            auth,
            max_replays: bounds.max_replays,
            pending: VecDeque::new(),
        }
    }

    /// Manual `Debug` body: the credentials never render (`Credentials` has its
    /// own redacted `Debug`) (issue #1142).
    pub(crate) fn debug(
        &self,
        f: &mut core::fmt::Formatter<'_>,
        name: &str,
        state: &dyn core::fmt::Debug,
    ) -> core::fmt::Result {
        f.debug_struct(name)
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "credentials",
                &self.auth.credentials().map(|_| "<redacted>"),
            )
            .field("state", state)
            .field(
                "pending",
                &self.pending.iter().map(|p| p.kind).collect::<Vec<_>>(),
            )
            .finish()
    }

    /// The endpoint this session was opened against.
    pub(crate) fn endpoint_url(&self) -> &url::Url {
        &self.endpoint_url
    }

    pub(crate) fn post_offer(&mut self, sdp_offer: Vec<u8>) -> Result<HttpRequest, Error> {
        let req = base_request(
            Method::POST,
            self.endpoint_url.clone(),
            Some(crate::session::content_type::SDP),
            sdp_offer,
        )?;
        self.send(PendingRequest::Offer, req)
    }

    pub(crate) fn answer_counter_offer(
        &mut self,
        session_url: url::Url,
        sdp_answer: Vec<u8>,
    ) -> Result<HttpRequest, Error> {
        let req = base_request(
            Method::PATCH,
            session_url,
            Some(crate::session::content_type::SDP),
            sdp_answer,
        )?;
        self.send(PendingRequest::CounterAnswer, req)
    }

    /// Trickle-ICE `PATCH`, conditional on the resource's current `ETag` when
    /// it has one.
    pub(crate) fn trickle(
        &mut self,
        session_url: url::Url,
        etag: Option<String>,
        fragment: Vec<u8>,
    ) -> Result<HttpRequest, Error> {
        let mut req = base_request(
            Method::PATCH,
            session_url,
            Some(crate::session::content_type::TRICKLE_ICE),
            fragment,
        )?;
        if let Some(etag) = etag {
            req.headers
                .typed_insert(IfMatch::from(http_util::etag(&etag)?));
        }
        self.send(PendingRequest::Trickle, req)
    }

    /// ICE-restart `PATCH` (`If-Match: *`).
    pub(crate) fn ice_restart(
        &mut self,
        session_url: url::Url,
        fragment: Vec<u8>,
    ) -> Result<HttpRequest, Error> {
        let mut req = base_request(
            Method::PATCH,
            session_url,
            Some(crate::session::content_type::TRICKLE_ICE),
            fragment,
        )?;
        req.headers.typed_insert(IfMatch::any());
        self.send(PendingRequest::IceRestart, req)
    }

    pub(crate) fn delete(&mut self, session_url: url::Url) -> Result<HttpRequest, Error> {
        let req = base_request(Method::DELETE, session_url, None, Vec::new())?;
        self.send(PendingRequest::Delete, req)
    }

    /// Retire the oldest request in flight: its response has been handled.
    pub(crate) fn settle(&mut self) {
        self.pending.pop_front();
    }

    /// Classify an established-session response by the request in flight.
    pub(crate) fn classify(
        &mut self,
        resp: HttpResponse,
        etag: &mut Option<String>,
    ) -> Result<Established, Error> {
        let kind = self.pending.pop_front().map(|p| p.kind);
        classify_established(kind, resp, etag)
    }

    /// Answer a `401` to the oldest request in flight: the same request again,
    /// now carrying `Digest` credentials computed from the response's
    /// challenge, for the caller to send. Each request is replayed at most
    /// [`AuthBounds::max_replays`] times; the replay joins the back of the queue, since its response
    /// arrives after those of the requests already sent.
    ///
    /// # Errors
    /// [`Error::Unauthorized`] when the challenge cannot be answered.
    pub(crate) fn unauthorized(&mut self, resp: &HttpResponse) -> Result<HttpRequest, Error> {
        let Some(mut in_flight) = self.pending.pop_front() else {
            return Err(Error::WrongState {
                operation: "on_response",
                state: "no request pending",
            });
        };
        let replay = self.answer_challenge(&in_flight, resp)?;
        in_flight.replays += 1;
        in_flight.authed = true;
        self.pending.push_back(in_flight);
        Ok(replay)
    }

    fn answer_challenge(
        &mut self,
        in_flight: &InFlight,
        resp: &HttpResponse,
    ) -> Result<HttpRequest, Error> {
        let refuse = |cause| Error::Unauthorized { cause };
        let request = &in_flight.request;
        if in_flight.replays >= self.max_replays {
            return Err(refuse(AuthFailure::Rejected));
        }
        if !broadcast_net::url_ref::same_origin(&self.endpoint_url, &request.url) {
            return Err(refuse(AuthFailure::CrossOrigin));
        }
        if self.auth.credentials().is_none() {
            return Err(refuse(AuthFailure::NoCredentials));
        }
        match self.auth.handle_unauthorized(
            resp.status,
            &resp.headers,
            in_flight.authed,
            in_flight.replays > 0,
        ) {
            AuthDecision::Replay | AuthDecision::ReplayStale => {}
            _ if in_flight.authed => return Err(refuse(AuthFailure::Rejected)),
            _ => return Err(refuse(AuthFailure::UnsupportedChallenge)),
        }
        let value = self
            .authorization(request)?
            .filter(|value| is_digest(value))
            .ok_or_else(|| refuse(AuthFailure::UnsupportedChallenge))?;
        let mut replay = request.clone();
        insert_authorization(&mut replay.headers, &value)?;
        Ok(replay)
    }

    fn authorization(&mut self, req: &HttpRequest) -> Result<Option<String>, Error> {
        let target = &req.url[url::Position::BeforePath..url::Position::AfterQuery];
        let ctx = RequestContext::new(req.method.as_str(), target).with_body(&req.body);
        self.auth
            .authorization(&ctx)
            .map_err(|_| invalid_authorization())
    }

    /// Record `req` as in flight and return it with the credentials the
    /// endpoint's origin receives: `Basic`/`Bearer` pre-emptively, `Digest`
    /// only once a challenge has been answered.
    fn send(&mut self, kind: PendingRequest, req: HttpRequest) -> Result<HttpRequest, Error> {
        let mut out = req.clone();
        let mut authed = false;
        self.auth.preauthorize_basic();
        if broadcast_net::url_ref::same_origin(&self.endpoint_url, &out.url)
            && let Some(value) = self.authorization(&out)?
            && (!matches!(
                self.auth.credentials(),
                Some(Credentials::Digest { .. } | Credentials::Password { .. })
            ) || is_digest(&value))
        {
            insert_authorization(&mut out.headers, &value)?;
            authed = true;
        }
        self.pending.push_back(InFlight {
            kind,
            request: req,
            replays: 0,
            authed,
        });
        Ok(out)
    }
}

fn invalid_authorization() -> Error {
    Error::InvalidHeader {
        header: AUTHORIZATION,
    }
}

/// A request with its `Content-Type` and no credentials.
fn base_request(
    method: Method,
    url: url::Url,
    content_type: Option<&'static str>,
    body: Vec<u8>,
) -> Result<HttpRequest, Error> {
    let mut headers = HeaderMap::new();
    if let Some(ct) = content_type {
        headers.typed_insert(http_util::content_type(ct)?);
    }
    Ok(HttpRequest {
        method,
        url,
        headers,
        body,
    })
}

fn is_digest(authorization: &str) -> bool {
    authorization
        .split_whitespace()
        .next()
        .is_some_and(|token| Scheme::from_token(token) == Scheme::Digest)
}

fn insert_authorization(headers: &mut HeaderMap, value: &str) -> Result<(), Error> {
    let mut value = HeaderValue::from_str(value).map_err(|_| invalid_authorization())?;
    value.set_sensitive(true);
    headers.insert(http::header::AUTHORIZATION, value);
    Ok(())
}

/// What an established-session response means.
pub(crate) enum Established {
    Terminated,
    IceRestart {
        sdp_fragment: Vec<u8>,
        new_etag: String,
    },
    Acknowledged,
}

/// Classify `resp` by the request that was in flight, refreshing `etag` when
/// the server supplied a new one.
pub(crate) fn classify_established(
    pending: Option<PendingRequest>,
    resp: HttpResponse,
    etag: &mut Option<String>,
) -> Result<Established, Error> {
    match pending {
        Some(PendingRequest::Delete) => match resp.status {
            StatusCode::OK | StatusCode::NO_CONTENT => Ok(Established::Terminated),
            _ => Err(http_error(&resp)),
        },
        Some(PendingRequest::IceRestart) => {
            match (resp.status, http_util::etag_of(&resp.headers)) {
                (StatusCode::OK, Some(new_etag)) => {
                    *etag = Some(new_etag.clone());
                    Ok(Established::IceRestart {
                        sdp_fragment: resp.body,
                        new_etag,
                    })
                }
                (StatusCode::OK, None) => Err(Error::MissingHeader { header: "ETag" }),
                _ => Err(http_error(&resp)),
            }
        }
        Some(PendingRequest::Trickle) => match resp.status {
            StatusCode::OK | StatusCode::NO_CONTENT => {
                if let Some(new_etag) = http_util::etag_of(&resp.headers) {
                    *etag = Some(new_etag);
                }
                Ok(Established::Acknowledged)
            }
            StatusCode::PRECONDITION_FAILED => {
                if let Some(current) = http_util::etag_of(&resp.headers) {
                    *etag = Some(current);
                }
                Err(http_error(&resp))
            }
            _ => Err(http_error(&resp)),
        },
        Some(PendingRequest::Offer | PendingRequest::CounterAnswer) | None => {
            Err(Error::WrongState {
                operation: "on_response",
                state: "established with no request pending",
            })
        }
    }
}

fn http_error(resp: &HttpResponse) -> Error {
    Error::Http {
        status: resp.status.as_u16(),
    }
}

#[cfg(test)]
mod auth_bound_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let server = AuthBounds::for_profile(Profile::Server);
        assert_eq!(server.max_replays, 4);
        assert_eq!(server.limits, AuthLimits::for_profile(Profile::Server));
        let headend = AuthBounds::for_profile(Profile::Headend);
        assert_eq!(headend.max_replays, 8);
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let replays = Profile::ALL.map(|p| AuthBounds::for_profile(p).max_replays);
        assert!(replays.windows(2).all(|w| w[0] <= w[1]));
    }
}
