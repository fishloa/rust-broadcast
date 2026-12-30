//! TS over HTTP: one request at a time, its redirects and challenges, and the TS it carries.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};
use url::Url;

use buffering_runtime::Hint;

use broadcast_core::stage::Instant;

use crate::ConnId;
use crate::error::TransportError;
use crate::events::{Action, Event, Status};
use crate::playout::Source as Playout;
use crate::source::api::{Cx, Said, Source};
use crate::source::fetch::conn::{ConnAlloc, ConnLease};
use crate::source::fetch::inflight::{
    HeadRoute, Outbox, ResponseHead, Routed, STATUS_PROXY_AUTH_REQUIRED, STATUS_UNAUTHORIZED,
    route_head,
};
use crate::source::ts_http::TsHttpSource;
use crate::source::ts_http_hold::StreamKind;
use crate::source::wake::WakeSlot;
use crate::tshttp::Action as TsAction;

/// The TS both links feed, and what it says.
pub(crate) struct TsFeed {
    pub(crate) ts: TsHttpSource,
    read: Option<usize>,
    undeclared: (BTreeSet<StreamKind>, bool),
    wake: WakeSlot,
    wake_tick: Duration,
}

impl TsFeed {
    pub(crate) fn new(ts: TsHttpSource, wake_tick: Duration) -> Self {
        Self {
            ts,
            read: None,
            undeclared: (BTreeSet::new(), false),
            wake: WakeSlot::default(),
            wake_tick,
        }
    }

    pub(crate) fn read(&mut self, bytes: &[u8], now: Instant) {
        self.ts.on_data(bytes, now);
        self.read = (!bytes.is_empty()).then_some(bytes.len());
    }

    pub(crate) fn wake_after(&mut self, after: Duration, now: Instant) -> Option<Said> {
        self.wake.arm(now, now.checked_add(after)?).map(Said::Do)
    }

    /// What the stream gave, in order.
    pub(crate) fn event(&mut self, said: &mut VecDeque<Said>) -> bool {
        let Some(item) = self.ts.poll_item() else {
            return false;
        };
        let Some(event) = item else {
            said.push_back(Said::ClockJump);
            return true;
        };
        if matches!(event, Event::Finite { .. }) {
            said.push_back(Said::Playout(Playout::Vod));
        }
        said.push_back(match event {
            Event::Status(Status::Establishing) => Said::Connected,
            event => Said::Event(event),
        });
        true
    }

    /// Once the stream gave everything: what it still waits for, the end of the read, the wake.
    pub(crate) fn rest(&mut self) -> Option<Said> {
        let undeclared = (self.ts.unresolved_kinds(), self.ts.holds_samples());
        if undeclared != self.undeclared {
            self.undeclared = undeclared.clone();
            let (kinds, held) = undeclared;
            return Some(Said::Undeclared { kinds, held });
        }
        let len = self.read.take()?;
        Some(Said::Chunk {
            len,
            pcrs: self.ts.pcrs().to_vec(),
        })
    }

    pub(crate) fn arm(&mut self, link_due: Option<Instant>, now: Instant) -> Option<Said> {
        let due = self.ts.next_deadline().into_iter().chain(link_due).min()?;
        // A deadline already due re-arms one tick out, so the poll that fires it arms the next.
        let at = if due <= now {
            now.checked_add(self.wake_tick)?
        } else {
            due
        };
        self.wake.arm(now, at).map(Said::Do)
    }
}

struct Request {
    url: Url,
    redirects: u32,
    authed: bool,
    stale_replayed: bool,
    replays: u32,
}

impl Routed for Request {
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
}

pub(crate) struct TsHttpPull {
    pub(crate) feed: TsFeed,
    conns: ConnAlloc,
    request: Option<(ConnLease, Request)>,
    /// A refused answer whose body is being read for its reason.
    refused: Option<ConnLease>,
    waits_for_credentials: bool,
    said: VecDeque<Said>,
    max_redirects: u32,
    max_unauthenticated_replays: u32,
}

impl TsHttpPull {
    pub(crate) fn new(ts: TsHttpSource, config: &crate::Config) -> Self {
        Self {
            feed: TsFeed::new(ts, config.wake_tick),
            conns: ConnAlloc::new(),
            request: None,
            refused: None,
            waits_for_credentials: false,
            said: VecDeque::new(),
            max_redirects: config.max_redirects,
            max_unauthenticated_replays: config.max_unauthenticated_replays,
        }
    }

    fn act(&mut self, action: Action) {
        self.said.push_back(Said::Do(action));
    }

    fn send(&mut self, mut request: Request, cx: &mut Cx<'_>) {
        let headers = crate::headers::to_header_map(&cx.auth.request_headers(&request.url, cx.now));
        request.authed = broadcast_auth::carries_credentials(&headers);
        if !request.authed && request.replays > self.max_unauthenticated_replays {
            self.failed(cx);
            return;
        }
        let lease = self.conns.lease();
        self.act(Action::HttpRequest {
            conn: lease.id(),
            method: http::Method::GET,
            url: request.url.clone(),
            headers,
            byte_range: None,
            identity: None,
        });
        self.request = Some((lease, request));
    }

    fn failed(&mut self, cx: &Cx<'_>) {
        self.feed.ts.on_failure(cx.now);
        self.said.push_back(Said::Hint(Hint::SourceError));
    }

    fn act_on(&mut self, action: TsAction, cx: &mut Cx<'_>) {
        match action {
            TsAction::Open { .. } => {
                self.feed.ts.flush_refused();
                if let Some(lease) = self.refused.take() {
                    self.act(Action::Close { conn: lease.id() });
                }
                let request = Request {
                    url: self.feed.ts.url().clone(),
                    redirects: 0,
                    authed: false,
                    stale_replayed: false,
                    replays: 0,
                };
                self.send(request, cx);
            }
            TsAction::Abort => {
                if let Some((lease, _)) = self.request.take() {
                    self.act(Action::Close { conn: lease.id() });
                }
            }
            TsAction::Reconnect { after } => self.said.extend(self.feed.wake_after(after, cx.now)),
        }
    }
}

impl Source for TsHttpPull {
    fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        cx: &mut Cx<'_>,
    ) {
        let Some((lease, request)) = self.request.take_if(|(lease, _)| lease.id() == conn) else {
            return;
        };
        cx.auth.receive_cookies(&request.url, headers, cx.now);
        let (mut actions, mut events) = (VecDeque::new(), VecDeque::new());
        let route = route_head(
            request,
            ResponseHead {
                conn,
                status,
                headers,
            },
            self.max_redirects,
            cx.auth,
            Outbox {
                actions: &mut actions,
                events: &mut events,
            },
            &mut Vec::new(),
        );
        self.said.extend(actions.into_iter().map(Said::Do));
        self.said.extend(events.into_iter().map(Said::Event));
        match route {
            HeadRoute::Send(mut request) => {
                if status.is_client_error() {
                    request.replays = request.replays.saturating_add(1);
                }
                self.send(request, cx);
            }
            HeadRoute::RedirectsExhausted(_) => self.failed(cx),
            HeadRoute::Parked => {
                self.waits_for_credentials = true;
                self.feed.wake = WakeSlot::default();
            }
            HeadRoute::Other(request) if status.is_success() => {
                self.request = Some((lease, request));
                self.feed.ts.on_response(status, headers, cx.now);
            }
            HeadRoute::Other(_)
                if matches!(
                    status,
                    StatusCode::FORBIDDEN | STATUS_UNAUTHORIZED | STATUS_PROXY_AUTH_REQUIRED
                ) =>
            {
                if status == StatusCode::FORBIDDEN {
                    self.said
                        .push_back(Said::Event(Event::Forbidden { status }));
                }
                self.act(Action::Close { conn });
                self.failed(cx);
            }
            HeadRoute::Other(_) => {
                self.feed.ts.on_response(status, headers, cx.now);
                if self.feed.ts.refused_wants_body() {
                    self.refused = Some(lease);
                } else {
                    self.feed.ts.flush_refused();
                    self.act(Action::Close { conn });
                }
            }
        }
    }

    fn on_data(&mut self, conn: ConnId, bytes: &[u8], cx: &mut Cx<'_>) {
        if self
            .refused
            .as_ref()
            .is_some_and(|lease| lease.id() == conn)
        {
            if self.feed.ts.on_refused_body(bytes, cx.now) {
                self.refused = None;
                self.feed.ts.flush_refused();
                self.act(Action::Close { conn });
            }
        } else if self
            .request
            .as_ref()
            .is_some_and(|(lease, _)| lease.id() == conn)
        {
            self.said.push_back(Said::Bytes {
                payload: bytes.len(),
                media: bytes.len(),
            });
            self.feed.read(bytes, cx.now);
        }
    }

    fn on_closed(&mut self, conn: ConnId, error: Option<&TransportError>, cx: &mut Cx<'_>) {
        if self.refused.take_if(|lease| lease.id() == conn).is_some() {
            self.feed.ts.flush_refused();
        } else if self
            .request
            .take_if(|(lease, _)| lease.id() == conn)
            .is_some()
        {
            self.said.push_back(Said::Hint(match error {
                Some(_) => Hint::SourceError,
                None => Hint::SourceEnded,
            }));
            self.feed.ts.set_read_paused(false, cx.now);
            self.feed.ts.on_closed(error, cx.now);
        }
    }

    fn on_deadline(&mut self, cx: &mut Cx<'_>) {
        if !cx.auth.is_waiting() {
            self.feed.ts.on_deadline(cx.now);
        }
    }

    fn on_credentials(&mut self, cx: &mut Cx<'_>) {
        if core::mem::take(&mut self.waits_for_credentials) {
            self.feed.ts.reconnect(cx.now);
        }
    }

    fn reconnect(&mut self, cx: &mut Cx<'_>) {
        self.feed.ts.reconnect(cx.now);
    }

    fn set_read_paused(&mut self, paused: bool, cx: &mut Cx<'_>) {
        self.feed.ts.set_read_paused(paused, cx.now);
        if let Some(conn) = self.request.as_ref().map(|(lease, _)| lease.id()) {
            self.act(if paused {
                Action::PauseRead { conn }
            } else {
                Action::ResumeRead { conn }
            });
        }
    }

    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said> {
        loop {
            if let Some(said) = self.said.pop_front() {
                return Some(said);
            }
            if self.feed.event(&mut self.said) {
                continue;
            }
            let Some(action) = self.feed.ts.poll_action() else {
                break;
            };
            self.act_on(action, cx);
        }
        // The policy's timers rest while the session waits for credentials.
        let rest = self.feed.rest();
        if cx.auth.is_waiting() {
            return rest;
        }
        rest.or_else(|| self.feed.arm(None, cx.now))
    }
}
