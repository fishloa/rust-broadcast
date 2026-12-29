//! The response handling the three pulls (HLS, DASH, Smooth) share: the table of requests in
//! flight, the bodies arriving on them, redirects and authentication, timeouts and inactivity,
//! refusals with their reasons, resuming a stalled body with a range request, and the one
//! decision of what a finished response is: a body, an unchanged `304`, or a failure with the
//! wait a `Retry-After` asked for. Nothing here knows HLS, DASH or Smooth.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;
use broadcast_net::mono_utc::MonoUtc;

use crate::ConnId;
use crate::events::{Action, ErrorKind, Event, Status};
use crate::source::fetch::BodyLimits;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::inflight::{
    HeadRoute, InFlight, Outbox, PurposeKind, Req, ResponseHead, Timeouts,
};
use crate::source::fetch::resume::{HeadOutcome, Stash, accept_head};
use crate::source::fetch::retry::{RefusedCapture, retry_after};
use crate::source::fetch::whole_micros;

const STATUS_FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const STATUS_NOT_MODIFIED: StatusCode = StatusCode::NOT_MODIFIED;
const STATUS_RANGE_NOT_SATISFIABLE: StatusCode = StatusCode::RANGE_NOT_SATISFIABLE;

/// What a finished request is: the body it carried, an unchanged `304`, or a failure with the wait
/// the server's `Retry-After` asked for.
pub(crate) enum Outcome<P, X> {
    Body(Req<P, X>),
    Unchanged(Req<P, X>),
    Failed {
        req: Req<P, X>,
        failure: Failure,
        retry_after: Option<Duration>,
    },
}

/// The settings of one [`Requests`].
pub(crate) struct Settings {
    pub(crate) body_limits: BodyLimits,
    pub(crate) manifest_timeout: Duration,
    pub(crate) segment_timeout: Duration,
    pub(crate) aux_timeout: Duration,
    pub(crate) segment_inactivity: Duration,
    pub(crate) max_redirects: u32,
    pub(crate) max_retry_after: Duration,
    pub(crate) max_refused_reason_bytes: usize,
    pub(crate) parked_segments: usize,
    pub(crate) max_parked_prefixes: usize,
    /// Whether the first accepted response head announces `Status::Establishing` (a pull that
    /// announces it itself sets this false).
    pub(crate) announce_establishing: bool,
}

impl Settings {
    pub(crate) fn from_config(config: &crate::events::Config) -> Self {
        Self {
            body_limits: BodyLimits::from_config(config),
            manifest_timeout: whole_micros(config.request_timeout),
            segment_timeout: whole_micros(config.segment_timeout),
            aux_timeout: whole_micros(config.dash.utc_timeout),
            segment_inactivity: config.segment_inactivity_timeout,
            max_redirects: config.max_redirects,
            max_retry_after: config.ts_http.max_retry_after,
            max_refused_reason_bytes: config.ts_http.max_refused_reason_bytes,
            parked_segments: config.parked_segments,
            max_parked_prefixes: config.max_parked_prefixes,
            announce_establishing: true,
        }
    }
}

/// The per-request facts a pull adds to its request type: the method, and the extra headers a
/// purpose needs. A pull that sends everything the same way uses [`Plain`].
pub(crate) trait Conduct<P, X>: Copy {
    fn method(&self, _purpose: P, _req: &Req<P, X>) -> http::Method {
        http::Method::GET
    }
    fn headers(&self, _purpose: P, _req: &Req<P, X>, _headers: &mut Vec<(String, String)>) {}
    fn is_head(&self, _purpose: P, req: &Req<P, X>) -> bool {
        self.method(_purpose, req) == http::Method::HEAD
    }
    /// A `2xx` head was accepted for this request: the pull may record what the head carried.
    fn accepted(&self, _req: &mut Req<P, X>, _headers: &HeaderMap, _now: Instant) {}
    /// The answer was `304`: the pull may record when it arrived.
    fn unchanged(&self, _req: &mut Req<P, X>, _now: Instant) {}
}

/// The conduct of a pull that sends every request as a `GET` with no headers of its own.
#[derive(Clone, Copy)]
pub(crate) struct Plain;

impl<P, X> Conduct<P, X> for Plain {}

/// The table of requests and their responses, shared by the pulls.
pub(crate) struct Requests<P: PurposeKind + PartialEq, X> {
    pub(crate) flight: InFlight<P, X>,
    stash: Stash<P>,
    parked: Vec<Req<P, X>>,
    refused_captures: BTreeMap<ConnId, RefusedCapture>,
    oversize_reported: BTreeSet<&'static str>,
    max_redirects: u32,
    max_retry_after: Duration,
    max_refused_reason_bytes: usize,
    body_limits: BodyLimits,
    established: bool,
}

impl<P: PurposeKind + PartialEq, X> Requests<P, X> {
    pub(crate) fn new(settings: &Settings, conn_alloc: ConnAlloc) -> Self {
        Self {
            flight: InFlight::new(
                Timeouts {
                    manifest: settings.manifest_timeout,
                    segment: settings.segment_timeout,
                    aux: settings.aux_timeout,
                },
                settings.segment_inactivity,
                conn_alloc,
            ),
            stash: Stash::with_segment_budget(
                settings.body_limits.segment,
                settings.parked_segments,
                settings.max_parked_prefixes,
            ),
            parked: Vec::new(),
            refused_captures: BTreeMap::new(),
            oversize_reported: BTreeSet::new(),
            max_redirects: settings.max_redirects,
            max_retry_after: settings.max_retry_after,
            max_refused_reason_bytes: settings.max_refused_reason_bytes,
            body_limits: settings.body_limits,
            established: !settings.announce_establishing,
        }
    }

    pub(crate) fn body_limits(&self) -> BodyLimits {
        self.body_limits
    }

    pub(crate) fn connects(&self) -> Vec<ConnId> {
        self.flight
            .reqs
            .keys()
            .chain(self.refused_captures.keys())
            .copied()
            .collect()
    }

    pub(crate) fn owns(&self, conn: ConnId) -> bool {
        self.flight.reqs.contains_key(&conn) || self.refused_captures.contains_key(&conn)
    }

    pub(crate) fn media_bytes(&self, is_media: impl Fn(P) -> bool) -> u64 {
        self.flight
            .bytes_of(is_media)
            .map_or(0, |bytes| bytes as u64)
    }

    #[cfg(test)]
    pub(crate) fn put_stash(&mut self, purpose: P, parked: crate::source::fetch::resume::Parked) {
        self.stash.put(purpose, parked);
    }

    pub(crate) fn take_stash(
        &mut self,
        purpose: &P,
        url: &str,
        byte_range: Option<broadcast_core::range::ByteRange>,
    ) -> Option<crate::source::fetch::resume::Parked> {
        self.stash.take(purpose, url, byte_range)
    }

    pub(crate) fn report_oversize(&mut self, field: &'static str, out: Outbox<'_>) {
        if self.oversize_reported.insert(field) {
            out.events.push_back(Event::Error {
                kind: ErrorKind::BodyTooLarge { field },
                fatal: false,
            });
        }
    }

    pub(crate) fn discard_stash(&mut self, purpose: &P) {
        self.stash.discard(purpose);
    }

    pub(crate) fn remove_parked(&mut self, keep: impl Fn(&P) -> bool) {
        self.parked.retain(|req| keep(&req.purpose));
    }

    pub(crate) fn take_parked(&mut self) -> Vec<Req<P, X>> {
        core::mem::take(&mut self.parked)
    }

    /// Empties the in-flight table, the stash and the parked queue, closing every connection in
    /// `out`.
    pub(crate) fn reset(&mut self, actions: &mut VecDeque<Action>) {
        let mut conns: Vec<ConnId> = self.flight.reqs.keys().copied().collect();
        conns.sort_unstable();
        for conn in conns {
            actions.push_back(Action::Close { conn });
        }
        self.flight.clear();
        self.stash.clear();
        self.parked.clear();
    }

    pub(crate) fn flush_refused(
        &mut self,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        for (conn, cap) in core::mem::take(&mut self.refused_captures) {
            events.push_back(cap.into_event());
            actions.push_back(Action::Close { conn });
        }
    }

    /// Takes the prefix a parked request of `purpose` the same URL and byte range kept, if any.
    pub(crate) fn park_into(&mut self, req: &mut Req<P, X>) {
        if let Some(parked) = self
            .stash
            .take(&req.purpose, &req.original_url, req.byte_range)
        {
            req.resume_from = Some(u64::try_from(parked.body.len()).unwrap_or(u64::MAX));
            req.body = parked.body;
            req.basis = Some(parked.basis);
        }
    }

    /// Sends `req`: flushes the refusals whose reason was being read, makes the headers of the
    /// session and the pull's own, and starts the request.
    pub(crate) fn send<C: Conduct<P, X>>(
        &mut self,
        mut req: Req<P, X>,
        conduct: C,
        auth: &mut AuthState,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        self.flush_refused(actions, events);
        let mut headers = auth.request_headers(&req.url, now);
        conduct.headers(req.purpose, &req, &mut headers);
        req.authed = broadcast_auth::carries_credentials(&crate::headers::to_header_map(&headers));
        let method = conduct.method(req.purpose, &req);
        self.flight.start(req, headers, method, now, actions);
    }

    /// A response head arrived on `conn`: redirects and authentication challenges are answered
    /// here (a redirect or a replay sends the request again, a credential wait parks it), and
    /// anything else goes on to [`Self::on_head`].
    pub(crate) fn on_response<C: Conduct<P, X>>(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: Instant,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
        conduct: C,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
        on_outcome: &mut dyn FnMut(
            &mut Self,
            Outcome<P, X>,
            Instant,
            &mut VecDeque<Action>,
            &mut VecDeque<Event>,
        ),
    ) {
        let Some(req) = self.flight.reqs.remove(&conn) else {
            return;
        };
        auth.receive_cookies(&req.url, headers, now);
        let head = ResponseHead {
            conn,
            status,
            headers,
        };
        match crate::source::fetch::inflight::route_head(
            req,
            head,
            self.max_redirects,
            auth,
            Outbox { actions, events },
            &mut self.parked,
        ) {
            HeadRoute::Send(req) => self.send(req, conduct, auth, now, actions, events),
            HeadRoute::RedirectsExhausted(req) => on_outcome(
                self,
                Outcome::Failed {
                    req,
                    failure: Failure::Transport,
                    retry_after: None,
                },
                now,
                actions,
                events,
            ),
            HeadRoute::Parked => {}
            HeadRoute::Other(req) => self.on_head(
                req, head, now, wall, auth, conduct, actions, events, on_outcome,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_head<C: Conduct<P, X>>(
        &mut self,
        mut req: Req<P, X>,
        head: ResponseHead<'_>,
        now: Instant,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
        conduct: C,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
        on_outcome: &mut dyn FnMut(
            &mut Self,
            Outcome<P, X>,
            Instant,
            &mut VecDeque<Action>,
            &mut VecDeque<Event>,
        ),
    ) {
        let ResponseHead {
            conn,
            status,
            headers,
        } = head;
        if status.is_success() {
            match accept_head(
                &mut req.body,
                &mut req.basis,
                &mut req.resume_from,
                status,
                headers,
                req.byte_range,
            ) {
                HeadOutcome::Refused => {
                    actions.push_back(Action::Close { conn });
                    on_outcome(
                        self,
                        Outcome::Failed {
                            req,
                            failure: Failure::Status(status.as_u16()),
                            retry_after: None,
                        },
                        now,
                        actions,
                        events,
                    );
                }
                HeadOutcome::Fallback => {
                    actions.push_back(Action::Close { conn });
                    self.send(req, conduct, auth, now, actions, events);
                }
                HeadOutcome::Oversize => {
                    actions.push_back(Action::Close { conn });
                    if let Some(field) = req.purpose.oversize_field()
                        && self.oversize_reported.insert(field)
                    {
                        events.push_back(Event::Error {
                            kind: ErrorKind::BodyTooLarge { field },
                            fatal: false,
                        });
                    }
                    on_outcome(
                        self,
                        Outcome::Failed {
                            req,
                            failure: Failure::TooLarge,
                            retry_after: None,
                        },
                        now,
                        actions,
                        events,
                    );
                }
                HeadOutcome::Accepted => {
                    req.responded_ok = true;
                    req.last_activity = now;
                    conduct.accepted(&mut req, headers, now);
                    if !self.established {
                        self.established = true;
                        events.push_back(Event::Status(Status::Establishing));
                    }
                    self.flight.reqs.insert(conn, req);
                }
            }
        } else if status == STATUS_RANGE_NOT_SATISFIABLE && req.resume_from.is_some() {
            actions.push_back(Action::Close { conn });
            req.resume_from = None;
            self.send(req, conduct, auth, now, actions, events);
        } else if status == STATUS_NOT_MODIFIED && req.purpose.not_modified() {
            actions.push_back(Action::Close { conn });
            conduct.unchanged(&mut req, now);
            on_outcome(self, Outcome::Unchanged(req), now, actions, events);
        } else {
            if status == STATUS_FORBIDDEN {
                events.push_back(Event::Forbidden { status });
            }
            if req.purpose.reports_not_found(status) {
                events.push_back(Event::Status(Status::NotFound));
            }
            let ra = retry_after(status, headers, now, wall, self.max_retry_after);
            crate::source::fetch::inflight::record_refusal(
                head,
                ra,
                &mut self.refused_captures,
                self.max_refused_reason_bytes,
                Outbox { actions, events },
            );
            on_outcome(
                self,
                Outcome::Failed {
                    req,
                    failure: Failure::Status(status.as_u16()),
                    retry_after: ra,
                },
                now,
                actions,
                events,
            );
        }
    }

    /// Body bytes arrived on `conn`: fed to the refused capture being read or to the request's
    /// body; a body over its cap is closed and reported once, and goes on as an oversize failure.
    pub(crate) fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) -> Option<Req<P, X>> {
        if let Some(cap) = self.refused_captures.get_mut(&conn) {
            if cap.push(bytes)
                && let Some(cap) = self.refused_captures.remove(&conn)
            {
                events.push_back(cap.into_event());
                actions.push_back(Action::Close { conn });
            }
            return None;
        }
        let req = self.flight.reqs.get_mut(&conn)?;
        if !req.responded_ok || bytes.is_empty() {
            return None;
        }
        req.last_activity = now;
        let field = req.purpose.oversize_field();
        if req.body.push(bytes).is_ok() {
            return None;
        }
        if let Some(field) = field
            && self.oversize_reported.insert(field)
        {
            events.push_back(Event::Error {
                kind: ErrorKind::BodyTooLarge { field },
                fatal: false,
            });
        }
        let req = self.flight.reqs.remove(&conn)?;
        actions.push_back(Action::Close { conn });
        Some(req)
    }

    /// The connection closed: the refused reason being read is emitted, and the request becomes
    /// `Body` when its body is complete, a transport failure otherwise.
    pub(crate) fn on_closed<C: Conduct<P, X>>(
        &mut self,
        conn: ConnId,
        error: Option<&crate::error::TransportError>,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
        conduct: C,
    ) -> Option<Outcome<P, X>> {
        let _ = (now, actions);
        if let Some(cap) = self.refused_captures.remove(&conn) {
            events.push_back(cap.into_event());
        }
        let mut req = self.flight.reqs.remove(&conn)?;
        let head_request = conduct.is_head(req.purpose, &req);
        let truncated = !head_request && req.body.is_truncated();
        if error.is_some() || !req.responded_ok || truncated {
            return Some(Outcome::Failed {
                req,
                failure: Failure::Transport,
                retry_after: None,
            });
        }
        if req.body.finish() {
            Some(Outcome::Body(req))
        } else {
            Some(Outcome::Failed {
                req,
                failure: Failure::Transport,
                retry_after: None,
            })
        }
    }

    /// Closes every request past its deadline as a timeout failure.
    pub(crate) fn expire(
        &mut self,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
        on_outcome: &mut dyn FnMut(
            &mut Self,
            Outcome<P, X>,
            Instant,
            &mut VecDeque<Action>,
            &mut VecDeque<Event>,
        ),
    ) {
        for conn in self.flight.overdue(now) {
            if let Some(req) = self.flight.reqs.remove(&conn) {
                actions.push_back(Action::Close { conn });
                on_outcome(
                    self,
                    Outcome::Failed {
                        req,
                        failure: Failure::Timeout,
                        retry_after: None,
                    },
                    now,
                    actions,
                    events,
                );
            }
        }
        self.expire_inactive(now, actions, events, on_outcome);
    }

    /// Closes every request stalled past the inactivity limit, like a timeout.
    pub(crate) fn expire_inactive(
        &mut self,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
        on_outcome: &mut dyn FnMut(
            &mut Self,
            Outcome<P, X>,
            Instant,
            &mut VecDeque<Action>,
            &mut VecDeque<Event>,
        ),
    ) {
        for conn in self.flight.stalled_conns(now, actions) {
            let stalled = self
                .flight
                .stall(conn, &mut self.stash, Outbox { actions, events });
            if let Some(req) = stalled {
                on_outcome(
                    self,
                    Outcome::Failed {
                        req,
                        failure: Failure::Timeout,
                        retry_after: None,
                    },
                    now,
                    actions,
                    events,
                );
            }
        }
    }
}
