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

use broadcast_auth::{Authenticator, Credentials, RequestContext, Scheme};
use headers::{HeaderMapExt, IfMatch};
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::Error;
use crate::error::AuthFailure;
use crate::http_util::{self, HttpRequest, HttpResponse};

/// The challenge `Basic` credentials are answered against before any `401`:
/// RFC 7617 lets a client send them pre-emptively.
const PREEMPTIVE_BASIC_CHALLENGE: &str = "Basic realm=\"\"";
/// RFC 6750 needs no challenge round-trip; the value is not inspected.
const BEARER_CHALLENGE: &str = "Bearer";
const CHALLENGE_SEPARATOR: &str = ", ";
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
    replayed: bool,
}

/// The request-building state a WHIP client and a WHEP player share: the
/// endpoint, the bound credentials, the authenticator answering for them and
/// the requests awaiting a response, oldest first (responses arrive in request
/// order).
pub(crate) struct SessionCore {
    endpoint_url: url::Url,
    credentials: Option<Credentials>,
    authenticator: Option<Authenticator>,
    pending: VecDeque<InFlight>,
}

impl SessionCore {
    pub(crate) fn new(endpoint_url: url::Url, credentials: Option<Credentials>) -> Self {
        Self {
            endpoint_url,
            credentials,
            authenticator: None,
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
                &self.credentials.as_ref().map(|_| "<redacted>"),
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
    /// once; the replay joins the back of the queue, since its response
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
        let replay =
            self.answer_challenge(&in_flight.request, in_flight.replayed, &resp.headers)?;
        in_flight.replayed = true;
        self.pending.push_back(in_flight);
        Ok(replay)
    }

    fn answer_challenge(
        &mut self,
        request: &HttpRequest,
        replayed: bool,
        headers: &HeaderMap,
    ) -> Result<HttpRequest, Error> {
        let refuse = |cause| Error::Unauthorized { cause };
        if replayed {
            return Err(refuse(AuthFailure::Rejected));
        }
        if !broadcast_common::url_ref::same_origin(&self.endpoint_url, &request.url) {
            return Err(refuse(AuthFailure::CrossOrigin));
        }
        let credentials = match &self.credentials {
            None => return Err(refuse(AuthFailure::NoCredentials)),
            Some(credentials @ Credentials::Digest { .. }) => credentials.clone(),
            Some(_) => return Err(refuse(AuthFailure::Rejected)),
        };
        let lines: Vec<&str> = headers
            .get_all(http::header::WWW_AUTHENTICATE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let mut authenticator = negotiate(&lines, credentials)
            .ok_or_else(|| refuse(AuthFailure::UnsupportedChallenge))?;
        let value = authorization(&mut authenticator, request)
            .map_err(|_| refuse(AuthFailure::UnsupportedChallenge))?;
        if !is_digest(&value) {
            return Err(refuse(AuthFailure::UnsupportedChallenge));
        }
        let mut replay = request.clone();
        insert_authorization(&mut replay.headers, &value)?;
        self.authenticator = Some(authenticator);
        Ok(replay)
    }

    /// Record `req` as in flight and return it with the credentials the
    /// endpoint's origin receives: `Basic`/`Bearer` pre-emptively, `Digest`
    /// only once a challenge has been answered.
    fn send(&mut self, kind: PendingRequest, req: HttpRequest) -> Result<HttpRequest, Error> {
        let mut out = req.clone();
        if broadcast_common::url_ref::same_origin(&self.endpoint_url, &out.url)
            && let Some(authenticator) = self.authenticator_for_request()?
        {
            let value = authorization(authenticator, &out)?;
            insert_authorization(&mut out.headers, &value)?;
        }
        self.pending.push_back(InFlight {
            kind,
            request: req,
            replayed: false,
        });
        Ok(out)
    }

    fn authenticator_for_request(&mut self) -> Result<Option<&mut Authenticator>, Error> {
        if self.authenticator.is_none() {
            let challenge = match &self.credentials {
                Some(Credentials::Basic { .. }) => PREEMPTIVE_BASIC_CHALLENGE,
                Some(Credentials::Bearer { .. }) => BEARER_CHALLENGE,
                _ => return Ok(None),
            };
            if let Some(credentials) = self.credentials.clone() {
                let authenticator = Authenticator::from_challenge(challenge, credentials)
                    .map_err(|_| invalid_authorization())?;
                self.authenticator = Some(authenticator);
            }
        }
        Ok(self.authenticator.as_mut())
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

/// An authenticator for the `WWW-Authenticate` lines taken together, or else
/// for the first line `credentials` can answer.
fn negotiate(lines: &[&str], credentials: Credentials) -> Option<Authenticator> {
    Authenticator::from_challenge(&lines.join(CHALLENGE_SEPARATOR), credentials.clone())
        .ok()
        .or_else(|| {
            lines
                .iter()
                .find_map(|line| Authenticator::from_challenge(line, credentials.clone()).ok())
        })
}

/// The `Authorization` value for `req`: Digest hashes its method and its
/// request-target in origin form (RFC 7616 §3.4, RFC 9112 §3.2.1).
fn authorization(authenticator: &mut Authenticator, req: &HttpRequest) -> Result<String, Error> {
    let target = &req.url[url::Position::BeforePath..url::Position::AfterQuery];
    let ctx = RequestContext::new(req.method.as_str(), target).with_body(&req.body);
    authenticator
        .authorization(&ctx)
        .map_err(|_| invalid_authorization())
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
