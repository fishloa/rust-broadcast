//! Generic WHIP/WHEP server state machine for a single session.

use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use headers::HeaderMapExt;
use http::{HeaderMap, StatusCode};

use super::{Profile, Whep, Whip, content_type};
use crate::Error;
use crate::http_util::{self, Precondition};

pub use crate::http_util::HttpResponse;

/// State of a server session.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// Awaiting POST with SDP offer.
    AwaitingOffer,
    /// WHEP only: counter-offer sent (406), awaiting the player's SDP answer
    /// via PATCH.
    CounterOffered {
        /// The resource's `ETag`, if one was already assigned.
        etag: Option<String>,
    },
    /// Session established — media flowing.
    Established {
        /// The resource's current `ETag`.
        etag: String,
    },
    /// Session terminated.
    Closed,
}

/// Events emitted by a server to the caller.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// SDP offer received — generate an answer.
    SdpOffer(Vec<u8>),
    /// WHEP only: the player's SDP answer to our counter-offer.
    SdpAnswer(Vec<u8>),
    /// Trickle ICE candidates received from the client.
    TrickleIce {
        /// SDP fragment body carrying the client's new ICE candidates.
        sdp_fragment: Vec<u8>,
        /// The `If-Match` `ETag` the client supplied, if any.
        if_match: Option<String>,
    },
    /// ICE restart requested by the client.
    IceRestart {
        /// SDP fragment body carrying the restarted ICE credentials/candidates.
        sdp_fragment: Vec<u8>,
    },
    /// Client terminated the session.
    Terminated,
}

/// Sans-IO server state machine for a single session, generic over the
/// direction [`Profile`]; use the [`WhipSession`] and [`WhepSession`] aliases.
pub struct Session<P: Profile> {
    session_url: url::Url,
    state: State,
    profile: PhantomData<P>,
}

/// Sans-IO WHIP server session (media server endpoint).
pub type WhipSession = Session<Whip>;

/// Sans-IO WHEP server session (media server / origin endpoint).
pub type WhepSession = Session<Whep>;

impl<P: Profile> core::fmt::Debug for Session<P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct(P::SERVER_NAME)
            .field("session_url", &self.session_url)
            .field("state", &self.state)
            .finish()
    }
}

impl<P: Profile> Session<P> {
    /// Create a new server session that will answer at `session_url`.
    pub fn new(session_url: url::Url) -> Self {
        Self {
            session_url,
            state: State::AwaitingOffer,
            profile: PhantomData,
        }
    }

    /// The session's current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The resource URL this session answers at.
    pub fn session_url(&self) -> &url::Url {
        &self.session_url
    }

    /// [`Self::on_post`] for a request whose headers the host has: the body
    /// must be stated as `application/sdp`
    /// ([`check_offer_content_type`](crate::whip::check_offer_content_type)).
    ///
    /// # Errors
    /// [`Error::UnsupportedMediaType`] for another content type, answered with
    /// a `415`; [`Error::WrongState`] like [`Self::on_post`].
    pub fn on_post_with_headers(
        &mut self,
        sdp_offer: Vec<u8>,
        headers: &HeaderMap,
    ) -> Result<Event, Error> {
        http_util::check_offer_content_type(headers)?;
        self.on_post(sdp_offer)
    }

    /// Process an incoming POST (SDP offer). The caller has checked its
    /// `Content-Type`; [`Self::on_post_with_headers`] does it here.
    pub fn on_post(&mut self, sdp_offer: Vec<u8>) -> Result<Event, Error> {
        if self.state != State::AwaitingOffer {
            return Err(Error::WrongState {
                operation: "POST",
                state: server_state_name(&self.state),
            });
        }
        Ok(Event::SdpOffer(sdp_offer))
    }

    /// Build the 201 Created response after generating an SDP answer.
    ///
    /// A session URL or `etag` that cannot be sent as a header (non-ASCII, a
    /// double quote in the tag) yields a `500 Internal Server Error` response
    /// with no `Location`, and leaves the session in its current state. A
    /// closed session answers `404 Not Found` and stays closed.
    pub fn accept(&mut self, sdp_answer: Vec<u8>, etag: String) -> HttpResponse {
        if self.state == State::Closed {
            return HttpResponse::new(StatusCode::NOT_FOUND);
        }
        let built = HttpResponse::new(StatusCode::CREATED)
            .with_content_type(content_type::SDP)
            .and_then(|r| r.with_location(self.session_url.as_str()))
            .and_then(|r| r.with_etag(&etag));
        match built {
            Ok(resp) => {
                self.state = State::Established { etag };
                resp.with_body(sdp_answer)
            }
            Err(_) => HttpResponse::new(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    /// Process an incoming PATCH (trickle ICE or ICE restart; for WHEP also the
    /// player's answer to a counter-offer).
    ///
    /// The body's media type comes from the typed `Content-Type` in `headers`
    /// (parameters such as `charset` are ignored, RFC 9110 §8.3.1), and
    /// `If-Match` is read as a typed RFC 9110 entity-tag list: `*` is an ICE
    /// restart, the session's current strong tag is a trickle update. An absent
    /// header is `428` for WHIP (RFC 9725 §4.3.1: this session always generates
    /// an ETag, and §4.3.2 makes entity-tags mandatory for Trickle ICE) and a
    /// plain trickle update for WHEP.
    ///
    /// # Errors
    /// [`Error::InvalidSdpFragment`] when `Content-Type` is not
    /// `application/trickle-ice-sdpfrag`;
    /// [`Error::InvalidHeader`] for a malformed `If-Match`;
    /// [`Error::PreconditionRequired`] when `If-Match` is absent (WHIP only);
    /// [`Error::ETagMismatch`] if it does not strongly match the session's tag;
    /// [`Error::WrongState`] outside [`State::Established`] (and, for WHEP,
    /// [`State::CounterOffered`]).
    pub fn on_patch(&mut self, body: Vec<u8>, headers: &HeaderMap) -> Result<Event, Error> {
        match &self.state {
            State::CounterOffered { .. }
                if http_util::content_type_is(headers, content_type::SDP) =>
            {
                Ok(Event::SdpAnswer(body))
            }
            State::Established { etag } => {
                if !http_util::content_type_is(headers, content_type::TRICKLE_ICE) {
                    return Err(Error::InvalidSdpFragment {
                        reason: alloc::format!(
                            "unexpected content-type: {}",
                            http_util::content_type_text(headers)
                        ),
                    });
                }
                match http_util::check_if_match(headers, etag)? {
                    Precondition::Any => Ok(Event::IceRestart { sdp_fragment: body }),
                    Precondition::Passes => Ok(Event::TrickleIce {
                        sdp_fragment: body,
                        if_match: Some(etag.clone()),
                    }),
                    Precondition::Absent if P::EGRESS => Ok(Event::TrickleIce {
                        sdp_fragment: body,
                        if_match: None,
                    }),
                    Precondition::Absent => Err(Error::PreconditionRequired { operation: "PATCH" }),
                }
            }
            _ => Err(Error::WrongState {
                operation: "PATCH",
                state: server_state_name(&self.state),
            }),
        }
    }

    /// Build the 204 No Content response for trickle ICE.
    pub fn ack_trickle(&self) -> HttpResponse {
        HttpResponse::new(StatusCode::NO_CONTENT)
    }

    /// Build the 200 OK response for ICE restart.
    ///
    /// A `new_etag` that cannot be sent as a header yields a `500` response and
    /// leaves the session's tag unchanged. A session that is not established
    /// (deleted while the restart was in flight) answers `404 Not Found` and
    /// keeps its state.
    pub fn ack_restart(&mut self, sdp_fragment: Vec<u8>, new_etag: String) -> HttpResponse {
        if !matches!(self.state, State::Established { .. }) {
            return HttpResponse::new(StatusCode::NOT_FOUND);
        }
        let built = HttpResponse::new(StatusCode::OK)
            .with_content_type(content_type::TRICKLE_ICE)
            .and_then(|r| r.with_etag(&new_etag));
        match built {
            Ok(resp) => {
                self.state = State::Established { etag: new_etag };
                resp.with_body(sdp_fragment)
            }
            Err(_) => HttpResponse::new(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    /// Process an incoming DELETE.
    pub fn on_delete(&mut self) -> Result<Event, Error> {
        match &self.state {
            State::Established { .. } | State::CounterOffered { .. } => {
                self.state = State::Closed;
                Ok(Event::Terminated)
            }
            _ => Err(Error::WrongState {
                operation: "DELETE",
                state: server_state_name(&self.state),
            }),
        }
    }

    /// Build the 200 OK response for DELETE.
    pub fn ack_delete(&self) -> HttpResponse {
        HttpResponse::new(StatusCode::OK)
    }
}

impl Session<Whep> {
    /// Build the 406 Not Acceptable counter-offer response.
    ///
    /// A `valid_until` that cannot be sent in a `Content-Type` parameter yields
    /// a `500` response and leaves the session's state unchanged.
    pub fn counter_offer(
        &mut self,
        sdp_offer: Vec<u8>,
        valid_until: Option<String>,
    ) -> HttpResponse {
        let ct = match valid_until {
            Some(ref date) if valid_until_is_sendable(date) => {
                alloc::format!("{}; valid-until=\"{date}\"", content_type::SDP)
            }
            Some(_) => return HttpResponse::new(StatusCode::INTERNAL_SERVER_ERROR),
            None => content_type::SDP.into(),
        };
        let built = HttpResponse::new(StatusCode::NOT_ACCEPTABLE)
            .with_location(self.session_url.as_str())
            .and_then(|r| r.with_content_type(&ct));
        match built {
            Ok(resp) => {
                self.state = State::CounterOffered { etag: None };
                resp.with_body(sdp_offer)
            }
            Err(_) => HttpResponse::new(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    /// Build 204 response after accepting player's SDP answer to counter-offer,
    /// carrying the resource's `ETag`.
    ///
    /// An `etag` that cannot be sent as a header yields a `500` response and
    /// leaves the state unchanged; a session that is not awaiting the answer
    /// answers `404 Not Found` and keeps its state.
    pub fn ack_answer(&mut self, etag: String) -> HttpResponse {
        if !matches!(self.state, State::CounterOffered { .. }) {
            return HttpResponse::new(StatusCode::NOT_FOUND);
        }
        match HttpResponse::new(StatusCode::NO_CONTENT).with_etag(&etag) {
            Ok(resp) => {
                self.state = State::Established { etag };
                resp
            }
            Err(_) => HttpResponse::new(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    /// Build 409 Conflict response (no active publisher), with a typed
    /// `Retry-After` (whole seconds) when `retry_after` is given.
    pub fn no_publisher(retry_after: Option<std::time::Duration>) -> HttpResponse {
        let mut resp = HttpResponse::new(StatusCode::CONFLICT);
        if let Some(delay) = retry_after {
            resp.headers.typed_insert(http_util::retry_after(delay));
        }
        resp
    }
}

/// Whether `valid_until` can be the value of a `Content-Type` parameter: no
/// control character, and none of `"` (the parameter's delimiter) or `>` (which
/// would forge the rest of a `Link` header).
fn valid_until_is_sendable(value: &str) -> bool {
    !value
        .chars()
        .any(|c| c.is_ascii_control() || matches!(c, '"' | '>'))
}

fn server_state_name(s: &State) -> &'static str {
    match s {
        State::AwaitingOffer => "awaiting-offer",
        State::CounterOffered { .. } => "counter-offered",
        State::Established { .. } => "established",
        State::Closed => "closed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_with_headers_is_checked_before_the_state_moves() {
        let mut session = WhepSession::new("http://host/session/1".parse().expect("a URL"));
        let mut headers = HeaderMap::new();
        let mut stated = |value: &'static str| {
            headers.insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static(value),
            );
            headers.clone()
        };
        let refused = session.on_post_with_headers(b"v=0".to_vec(), &stated("application/json"));
        assert!(matches!(refused, Err(Error::UnsupportedMediaType { .. })));
        let taken = session.on_post_with_headers(b"v=0".to_vec(), &stated("application/sdp"));
        assert!(matches!(taken, Ok(Event::SdpOffer(offer)) if offer == b"v=0"));
    }

    /// Audit-22 #3009: `WrongState` reports these names, so each server state
    /// must have its own. Bite test: a constant (the mutant) makes every
    /// error name the same state.
    #[test]
    fn every_server_state_has_its_own_name() {
        let cases = [
            (State::AwaitingOffer, "awaiting-offer"),
            (
                State::CounterOffered {
                    etag: Some("e1".to_string()),
                },
                "counter-offered",
            ),
            (
                State::Established {
                    etag: "e1".to_string(),
                },
                "established",
            ),
            (State::Closed, "closed"),
        ];
        for (state, expected) in cases {
            assert_eq!(server_state_name(&state), expected, "{state:?}");
        }
    }

    /// Audit-22 #3009: the session's `Debug` names the profile, the resource
    /// URL and the state. Bite test: an empty `Debug` (the mutant) hides all
    /// three.
    #[test]
    fn session_debug_names_the_profile_url_and_state() {
        let session =
            WhipSession::new(url::Url::parse("https://whip.example.com/session/abc").unwrap());
        let rendered = format!("{session:?}");
        assert!(rendered.contains("whip.example.com"), "{rendered}");
        assert!(rendered.contains("/session/abc"), "{rendered}");
        assert!(rendered.contains("AwaitingOffer"), "{rendered}");
        assert!(rendered.contains(Whip::SERVER_NAME), "{rendered}");
    }
}
