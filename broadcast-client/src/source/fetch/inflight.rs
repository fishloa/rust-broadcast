//! The in-flight request table shared by the HLS and DASH adapters: request records, per-class
//! timeouts, deadline and inactivity bookkeeping, and the connection-lease dance of sending one.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::ToString;
use alloc::vec::Vec;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

use crate::ConnId;
use crate::events::{Action, Event, ResumeMode, Status};
use crate::redirect;
use crate::source::fetch::body::BodyAcc;
use crate::source::fetch::conn::{ConnAlloc, ConnLease};
use crate::source::fetch::deadlines::Deadlines;
use crate::source::fetch::inactivity::{Expired, Inactivity};
use crate::source::fetch::resume::{Basis, Parked, Stash};
use crate::source::fetch::retry::RefusedCapture;
use broadcast_auth::{AuthDecision, AuthState};
use broadcast_core::stage::Instant;
use http::{HeaderMap, StatusCode};

#[derive(Debug, Clone, Copy)]
pub(crate) enum TimeoutClass {
    Manifest,
    Segment,
    Aux,
}

pub(crate) trait PurposeKind: Copy {
    /// The pull's own facts a request carries (the part of its history the purpose asks about).
    type Facts;
    fn is_media(self) -> bool;
    fn timeout_class(self) -> TimeoutClass;
    fn oversize_field(self) -> Option<&'static str>;
    /// Whether a `304` to this purpose is an unchanged answer (`Unchanged`) rather than a
    /// failure.
    fn not_modified(self) -> bool {
        false
    }
    /// Whether an error status of this purpose is reported as "not found" (`404` or `410`).
    fn reports_not_found(self, _status: StatusCode, _facts: &Self::Facts) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub(crate) manifest: Duration,
    pub(crate) segment: Duration,
    pub(crate) aux: Duration,
}

impl Timeouts {
    fn of(&self, class: TimeoutClass) -> Duration {
        match class {
            TimeoutClass::Manifest => self.manifest,
            TimeoutClass::Segment => self.segment,
            TimeoutClass::Aux => self.aux,
        }
    }
}

pub(crate) struct Req<P, X> {
    pub(crate) purpose: P,
    pub(crate) original_url: alloc::string::String,
    pub(crate) url: Url,
    pub(crate) method: http::Method,
    pub(crate) byte_range: Option<broadcast_core::range::ByteRange>,
    pub(crate) redirects: u32,
    pub(crate) authed: bool,
    pub(crate) stale_replayed: bool,
    pub(crate) replays: u32,
    pub(crate) lease: Option<ConnLease>,
    pub(crate) started: Instant,
    pub(crate) last_activity: Instant,
    pub(crate) responded_ok: bool,
    pub(crate) head: Option<Head>,
    pub(crate) basis: Option<Basis>,
    pub(crate) resume_from: Option<u64>,
    pub(crate) body: BodyAcc,
    pub(crate) extra: X,
}

/// The head of the accepted response: when it arrived, and the validators it carried.
#[derive(Debug, Clone, Default)]
pub(crate) struct Head {
    pub(crate) at: Instant,
    pub(crate) date: Option<jiff::Timestamp>,
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
}

impl Head {
    pub(crate) fn of(headers: &HeaderMap, at: Instant) -> Self {
        let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
        Self {
            at,
            date: text(http::header::DATE)
                .and_then(|t| broadcast_net::http_date::parse_http_date(t).ok()),
            etag: text(http::header::ETAG).map(str::to_owned),
            last_modified: text(http::header::LAST_MODIFIED).map(str::to_owned),
        }
    }
}

impl<P: PurposeKind, X> Req<P, X> {
    pub(crate) fn new(
        purpose: P,
        url: Url,
        byte_range: Option<broadcast_core::range::ByteRange>,
        body_limit: usize,
        extra: X,
    ) -> Self {
        let url = redirect::request_url(url);
        Self {
            purpose,
            original_url: url.to_string(),
            url,
            method: http::Method::GET,
            byte_range,
            redirects: 0,
            authed: false,
            replays: 0,
            stale_replayed: false,
            lease: None,
            started: Instant::ZERO,
            last_activity: Instant::ZERO,
            responded_ok: false,
            head: None,
            basis: None,
            resume_from: None,
            body: BodyAcc::new(body_limit),
            extra,
        }
    }

    fn deadline(&self, timeouts: &Timeouts) -> Option<Instant> {
        self.started
            .checked_add(timeouts.of(self.purpose.timeout_class()))
    }
}

pub(crate) struct InFlight<P, X> {
    pub(crate) reqs: HashMap<ConnId, Req<P, X>>,
    pub(crate) deadlines: Deadlines<ConnId>,
    inactivity: Inactivity,
    conn_alloc: ConnAlloc,
    pub(crate) timeouts: Timeouts,
}

impl<P: PurposeKind + PartialEq, X> InFlight<P, X> {
    pub(crate) fn new(timeouts: Timeouts, inactivity: Duration, conn_alloc: ConnAlloc) -> Self {
        Self {
            reqs: HashMap::new(),
            deadlines: Deadlines::new(),
            inactivity: Inactivity::new(inactivity),
            conn_alloc,
            timeouts,
        }
    }

    pub(crate) fn start(
        &mut self,
        mut req: Req<P, X>,
        mut headers: Vec<(alloc::string::String, alloc::string::String)>,
        method: http::Method,
        now: Instant,
        actions: &mut VecDeque<Action>,
    ) {
        req.started = now;
        req.last_activity = now;
        req.responded_ok = false;
        req.method = method.clone();
        let resume = req
            .resume_from
            .zip(req.basis.as_ref())
            .and_then(|(received, basis)| basis.request_headers(received));
        match &resume {
            Some(resume) => headers.extend(resume.iter().cloned()),
            None => {
                req.resume_from = None;
                req.basis = None;
                req.body.reset();
            }
        }
        let lease = self.conn_alloc.lease();
        let conn = lease.id();
        req.lease = Some(lease);
        let timeout = self.timeouts.of(req.purpose.timeout_class());
        actions.push_back(Action::HttpRequest {
            conn,
            method,
            url: req.url.clone(),
            headers: crate::headers::to_header_map(&headers),
            byte_range: req.byte_range.filter(|_| resume.is_none()),
            identity: None,
        });
        let deadline = now.checked_add(timeout);
        if let Some(deadline) = deadline {
            actions.push_back(Action::WakeAt(deadline));
        }
        if req.purpose.is_media()
            && let Some(at) = self.inactivity.arm(conn, now)
        {
            actions.push_back(Action::WakeAt(at));
        }
        self.reqs.insert(conn, req);
        if let Some(deadline) = deadline {
            self.deadlines.arm(conn, deadline);
        }
        let timeouts = &self.timeouts;
        self.deadlines.compact(self.reqs.len(), || {
            self.reqs
                .iter()
                .filter_map(|(conn, r)| r.deadline(timeouts).map(|d| (d, *conn)))
        });
        let reqs = &self.reqs;
        self.inactivity.compact(|| {
            reqs.iter()
                .filter(|(_, r)| r.purpose.is_media())
                .map(|(conn, r)| (*conn, r.last_activity))
                .collect()
        });
    }

    pub(crate) fn overdue(&mut self, now: Instant) -> Vec<ConnId> {
        let reqs = &self.reqs;
        let timeouts = &self.timeouts;
        self.deadlines.expire(now, |conn, deadline| {
            reqs.get(conn)
                .is_some_and(|r| r.deadline(timeouts) == Some(deadline))
        })
    }

    pub(crate) fn inactive(&mut self, now: Instant) -> Expired {
        let reqs = &self.reqs;
        self.inactivity
            .expire(now, |conn| reqs.get(&conn).map(|r| r.last_activity))
    }

    /// The body bytes received so far of the requests `is_segment` names; `None` when none of them
    /// is in flight.
    pub(crate) fn bytes_of(&self, is_segment: impl Fn(P) -> bool) -> Option<usize> {
        self.reqs
            .values()
            .filter(|req| is_segment(req.purpose))
            .map(|req| req.body.len())
            .reduce(usize::saturating_add)
    }

    pub(crate) fn clear(&mut self) {
        self.reqs.clear();
        self.deadlines.clear();
        self.inactivity.clear();
    }

    pub(crate) fn stalled_conns(
        &mut self,
        now: Instant,
        actions: &mut VecDeque<Action>,
    ) -> Vec<ConnId> {
        let expired = self.inactive(now);
        for at in expired.wakes {
            actions.push_back(Action::WakeAt(at));
        }
        expired.stalled
    }

    pub(crate) fn stall(
        &mut self,
        conn: ConnId,
        stash: &mut Stash<P>,
        out: Outbox<'_>,
    ) -> Option<Req<P, X>> {
        let Outbox { actions, events } = out;
        let mut req = self.reqs.remove(&conn)?;
        let received = u64::try_from(req.body.len()).unwrap_or(u64::MAX);
        let kept = (req.responded_ok || req.resume_from.is_some())
            .then(|| req.basis.take())
            .flatten()
            .filter(|basis| basis.request_headers(received).is_some());
        let resume = if kept.is_some() {
            ResumeMode::Range
        } else {
            ResumeMode::Full
        };
        if let Some(basis) = kept {
            stash.put(
                req.purpose,
                Parked {
                    url: req.original_url.clone(),
                    byte_range: req.byte_range,
                    body: core::mem::replace(&mut req.body, BodyAcc::new(0)),
                    basis,
                },
            );
        }
        events.push_back(Event::Status(Status::RequestStalled { resume }));
        actions.push_back(Action::Close { conn });
        Some(req)
    }
}

pub(crate) const STATUS_UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;
pub(crate) const STATUS_PROXY_AUTH_REQUIRED: StatusCode = StatusCode::PROXY_AUTHENTICATION_REQUIRED;

/// A request [`route_head`] can follow through a redirect or an authentication challenge.
pub(crate) trait Routed {
    fn url(&self) -> &Url;
    fn follow(&mut self, target: Url);
    fn redirects(&self) -> u32;
    fn authed(&self) -> bool;
    fn stale_replayed(&self) -> bool;
    fn mark_stale_replayed(&mut self);
    fn replays(&self) -> u32;
    fn count_replay(&mut self);
}

impl<P, X> Routed for Req<P, X> {
    fn url(&self) -> &Url {
        &self.url
    }

    fn follow(&mut self, target: Url) {
        self.redirects = self.redirects.saturating_add(1);
        self.url = target;
    }

    fn redirects(&self) -> u32 {
        self.redirects
    }

    fn authed(&self) -> bool {
        self.authed
    }

    fn stale_replayed(&self) -> bool {
        self.stale_replayed
    }

    fn mark_stale_replayed(&mut self) {
        self.stale_replayed = true;
    }

    fn replays(&self) -> u32 {
        self.replays
    }

    fn count_replay(&mut self) {
        self.replays = self.replays.saturating_add(1);
    }
}

/// What one request lineage may do before [`route_head`] gives up on it.
#[derive(Clone, Copy)]
pub(crate) struct RouteLimits {
    pub(crate) max_redirects: u32,
    pub(crate) max_unauthenticated_replays: u32,
}

impl RouteLimits {
    pub(crate) fn from_config(config: &crate::events::Config) -> Self {
        Self {
            max_redirects: config.max_redirects,
            max_unauthenticated_replays: config.max_unauthenticated_replays,
        }
    }
}

pub(crate) enum HeadRoute<R> {
    Send(R),
    RedirectsExhausted(R),
    Parked,
    Other(R),
}

pub(crate) struct Outbox<'a> {
    pub(crate) actions: &'a mut VecDeque<Action>,
    pub(crate) events: &'a mut VecDeque<Event>,
}

#[derive(Clone, Copy)]
pub(crate) struct ResponseHead<'a> {
    pub(crate) conn: ConnId,
    pub(crate) status: StatusCode,
    pub(crate) headers: &'a HeaderMap,
}

pub(crate) fn route_head<R: Routed>(
    mut req: R,
    head: ResponseHead<'_>,
    limits: RouteLimits,
    auth: &mut AuthState,
    out: Outbox<'_>,
    parked: &mut Vec<R>,
) -> HeadRoute<R> {
    let ResponseHead {
        conn,
        status,
        headers,
    } = head;
    let Outbox { actions, events } = out;
    if redirect::REDIRECT_STATUSES.contains(&status.as_u16()) {
        actions.push_back(Action::Close { conn });
        return match redirect::resolve(req.url(), headers, req.redirects(), limits.max_redirects) {
            Some(target) => {
                req.follow(target);
                HeadRoute::Send(req)
            }
            None => HeadRoute::RedirectsExhausted(req),
        };
    }
    if (status == STATUS_UNAUTHORIZED || status == STATUS_PROXY_AUTH_REQUIRED)
        && req.url().origin() == auth.origin().origin()
    {
        actions.push_back(Action::Close { conn });
        return match auth.handle_unauthorized(status, headers, req.authed(), req.stale_replayed()) {
            AuthDecision::Replay | AuthDecision::ReplayStale
                if !req.authed() && req.replays() >= limits.max_unauthenticated_replays =>
            {
                HeadRoute::Other(req)
            }
            AuthDecision::Replay => {
                req.count_replay();
                HeadRoute::Send(req)
            }
            AuthDecision::ReplayStale => {
                req.mark_stale_replayed();
                req.count_replay();
                HeadRoute::Send(req)
            }
            AuthDecision::Wait(wait) => {
                events.extend(wait.into_iter().map(Event::from));
                parked.push(req);
                HeadRoute::Parked
            }
            _ => HeadRoute::Other(req),
        };
    }
    HeadRoute::Other(req)
}

pub(crate) fn record_refusal(
    head: ResponseHead<'_>,
    retry_after: Option<Duration>,
    refused_captures: &mut BTreeMap<ConnId, RefusedCapture>,
    max_reason_bytes: usize,
    out: Outbox<'_>,
) {
    let ResponseHead {
        conn,
        status,
        headers,
    } = head;
    let Outbox { actions, events } = out;
    let refused =
        status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE;
    if refused {
        let cap = RefusedCapture::new(status, retry_after, headers, max_reason_bytes);
        if cap.wants_body() {
            refused_captures.insert(conn, cap);
            return;
        }
        events.push_back(cap.into_event());
    }
    actions.push_back(Action::Close { conn });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::fetch::conn::ConnAlloc;

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Kind {
        Segment,
    }

    impl PurposeKind for Kind {
        type Facts = ();

        fn is_media(self) -> bool {
            true
        }

        fn timeout_class(self) -> TimeoutClass {
            TimeoutClass::Segment
        }

        fn oversize_field(self) -> Option<&'static str> {
            None
        }
    }

    fn timeouts() -> Timeouts {
        Timeouts {
            manifest: Duration::from_micros(1_000),
            segment: Duration::from_micros(1_000),
            aux: Duration::from_micros(1_000),
        }
    }

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    struct Lineage {
        url: Url,
        authed: bool,
        replays: u32,
    }

    impl Routed for Lineage {
        fn url(&self) -> &Url {
            &self.url
        }
        fn follow(&mut self, target: Url) {
            self.url = target;
        }
        fn redirects(&self) -> u32 {
            0
        }
        fn authed(&self) -> bool {
            self.authed
        }
        fn stale_replayed(&self) -> bool {
            false
        }
        fn mark_stale_replayed(&mut self) {}
        fn replays(&self) -> u32 {
            self.replays
        }
        fn count_replay(&mut self) {
            self.replays += 1;
        }
    }

    fn challenged(authed: bool, replays: u32, cap: u32) -> (HeadRoute<Lineage>, u32) {
        let url = Url::parse("http://o.test/a").expect("URL");
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::config().auth_limits,
        );
        auth.set_credentials(broadcast_auth::Credentials::Basic {
            username: "u".into(),
            password: "p".into(),
        });
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::WWW_AUTHENTICATE,
            http::HeaderValue::from_static("Basic realm=\"r\""),
        );
        let (mut actions, mut events) = (VecDeque::new(), VecDeque::new());
        let route = route_head(
            Lineage {
                url,
                authed,
                replays,
            },
            ResponseHead {
                conn: ConnId::new(1),
                status: StatusCode::UNAUTHORIZED,
                headers: &headers,
            },
            RouteLimits {
                max_redirects: 5,
                max_unauthenticated_replays: cap,
            },
            &mut auth,
            Outbox {
                actions: &mut actions,
                events: &mut events,
            },
            &mut Vec::new(),
        );
        let counted = match &route {
            HeadRoute::Send(lineage) | HeadRoute::Other(lineage) => lineage.replays,
            _ => 0,
        };
        (route, counted)
    }

    #[test]
    fn an_unauthenticated_lineage_is_replayed_up_to_its_cap_for_every_pull() {
        let (route, counted) = challenged(false, 2, 3);
        assert!(matches!(route, HeadRoute::Send(_)));
        assert_eq!(counted, 3, "the replay is counted");
        let (route, counted) = challenged(false, 3, 3);
        assert!(
            matches!(route, HeadRoute::Other(_)),
            "past the cap the challenge is the answer"
        );
        assert_eq!(counted, 3, "a refused replay is not counted");
        let (route, _) = challenged(true, 9, 3);
        assert!(
            matches!(route, HeadRoute::Other(_) | HeadRoute::Parked),
            "an authenticated request is answered by the credentials, not the cap"
        );
    }

    #[test]
    fn the_request_action_carries_the_method_it_was_started_with() {
        for method in [http::Method::GET, http::Method::HEAD, http::Method::POST] {
            let mut flight =
                InFlight::<Kind, ()>::new(timeouts(), Duration::from_micros(100), ConnAlloc::new());
            let mut actions = VecDeque::new();
            let req = Req::new(
                Kind::Segment,
                Url::parse("http://a/x.ts").unwrap(),
                None,
                16,
                (),
            );
            flight.start(req, Vec::new(), method.clone(), at(0), &mut actions);
            let sent = actions.iter().find_map(|action| match action {
                Action::HttpRequest { method, .. } => Some(method.clone()),
                _ => None,
            });
            assert_eq!(sent, Some(method));
        }
    }

    #[test]
    fn clear_forgets_every_request_and_its_inactivity() {
        let mut flight =
            InFlight::<Kind, ()>::new(timeouts(), Duration::from_micros(100), ConnAlloc::new());
        let mut actions = VecDeque::new();
        let req = Req::new(
            Kind::Segment,
            Url::parse("http://a/x.ts").unwrap(),
            None,
            16,
            (),
        );
        flight.start(req, Vec::new(), http::Method::GET, at(0), &mut actions);
        let conn = *flight.reqs.keys().next().expect("a started request");
        assert_eq!(flight.reqs.len(), 1);
        flight.clear();
        assert!(flight.reqs.is_empty(), "the request is gone");
        assert_eq!(flight.deadlines.len(), 0, "its deadline is gone");
        assert_eq!(
            flight.inactive(at(10_000)),
            Expired::default(),
            "nothing has a deadline to stall"
        );
        assert!(
            flight.reqs.get_mut(&conn).is_none(),
            "data for a forgotten request has nowhere to go"
        );
    }
}
