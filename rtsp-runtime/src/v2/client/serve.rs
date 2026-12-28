//! The client as the one that answers: OPTIONS, PLAY_NOTIFY, REDIRECT and TEARDOWN of the server
//! (RFC 7826 §13, Table 7). An answer goes out ahead of everything the host does next and takes no
//! place among the requests of the client.

use broadcast_core::damage::Severity;
use broadcast_core::error::LimitExceeded;
use broadcast_core::stage::Instant;
use rtsp_types::headers::{self, HeaderName as WireName};
use rtsp_types::{Message, Request, Response, Version};
use url::Url;

use super::config::ClientConfig;
use super::connection::Connection;
use super::event::{Disconnect, Event, SessionEnd, SessionKey};
use super::incoming::{Location, Notification, Redirect, RedirectDue, ServerTeardown};
use super::read::HeaderReader;
use super::request::Headers;
use super::session::{Entry, Schedule};
use super::{Client, Outbound, skipped, wide};
use crate::StatusCode;
use crate::client::{RequestBytes, serialize};
use crate::v2::{
    CSeq, HeaderName, NotifyReason, ProxySupported, Reading, Require, Session, SessionToken,
    Supported, Timestamp, Unsupported,
};

/// A method the client answers with something other than 501.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Task {
    Options,
    Notify,
    Redirect,
    Teardown,
}

impl Task {
    const ALL: [Self; 4] = [Self::Options, Self::Notify, Self::Redirect, Self::Teardown];

    const fn method(self) -> &'static str {
        match self {
            Self::Options => "OPTIONS",
            Self::Notify => "PLAY_NOTIFY",
            Self::Redirect => "REDIRECT",
            Self::Teardown => "TEARDOWN",
        }
    }

    fn of(request: &Request<Vec<u8>>) -> Option<Self> {
        let method = <&str>::from(request.method());
        Self::ALL.into_iter().find(|task| task.method() == method)
    }

    fn public() -> (WireName, String) {
        let methods = Self::ALL.map(Self::method);
        (headers::PUBLIC, methods.join(", "))
    }
}

/// Which sessions a request is about.
#[derive(Debug, Clone, Copy)]
enum Scope {
    Session(SessionKey),
    /// Every session the server has on this connection, and the connection.
    Connection,
}

impl Scope {
    const fn session(self) -> Option<SessionKey> {
        match self {
            Self::Session(session) => Some(session),
            Self::Connection => None,
        }
    }
}

/// What an accepted request asks for.
enum Work {
    Nothing,
    Notify(SessionKey, Notification),
    Redirect(Scope, Redirect),
    Teardown(Scope, ServerTeardown),
}

struct Refused {
    status: StatusCode,
    why: &'static str,
    headers: Headers,
}

const fn refused(status: StatusCode, why: &'static str) -> Refused {
    Refused {
        status,
        why,
        headers: Headers::new(),
    }
}

const NO_SESSION: Refused = refused(StatusCode::SessionNotFound, "no such session");

/// The `Session` of a request.
enum Named {
    Nothing,
    /// A value that is no session identifier, which must not pass for no header at all.
    Unreadable,
    Session(SessionToken),
}

impl Named {
    fn read(headers: &mut HeaderReader<'_>) -> Self {
        let is_there = headers.text(&headers::SESSION).is_some();
        match headers.value(HeaderName::Session, Session::parse) {
            Some(session) => Self::Session(session.id().clone()),
            None if is_there => Self::Unreadable,
            None => Self::Nothing,
        }
    }
}

impl Client {
    /// Answers a request of the server, and does what it asks for.
    pub(super) fn on_request(
        &mut self,
        request: &Request<Vec<u8>>,
        now: Instant,
    ) -> crate::Result<()> {
        const REQUEST: &str = "RTSP request from the server";
        let sessions = self.sessions.len();
        self.answered_sessions = match self.unwritten_answers {
            0 => sessions,
            _ => self.answered_sessions.max(sessions),
        };
        let cap = self.answer_cap();
        if self.unwritten_answers >= cap {
            let value = wide(self.unwritten_answers).saturating_add(1);
            let limit = LimitExceeded::new("unwritten answers", wide(cap), value);
            self.give_up(super::Failure::Limit(Box::new(limit)));
            return Ok(());
        }
        let limits = self.config.limits.header;
        let mut headers = HeaderReader::new(request.as_ref(), &limits);
        let named = Named::read(&mut headers);
        let closes = headers.closes();
        let judged = self.judge(request, &named, &mut headers, now);

        let mut reports = headers.into_reports();
        let (status, extra, work) = match judged {
            Ok(work) => {
                let options = matches!(work, Work::Nothing).then(Task::public);
                (StatusCode::Ok, options.into_iter().collect(), work)
            }
            Err(refused) => {
                reports.push(skipped(REQUEST, refused.why, Severity::Informational));
                (refused.status, refused.headers, Work::Nothing)
            }
        };
        self.reply(request, status, extra, &named, now)?;

        // What the server asked for is done even when a report about it ends the connection.
        let mut refused: Option<crate::Error> = None;
        for report in reports {
            if let Err(error) = self.report(report) {
                refused.get_or_insert(error);
            }
        }
        self.perform(work, now);
        if let Some(error) = refused {
            return Err(error);
        }
        if closes && self.connection.is_some() {
            self.close_with(Disconnect::ServerCloses);
        }
        Ok(())
    }

    /// What the host may leave unpolled: a share for each session there was while the answers piled up, and
    /// one for the requests that name none. A session that such an answer has ended keeps its share, or
    /// the server could not end many of them in a row. At most `max_sessions + 1` shares, as sessions are bounded.
    fn answer_cap(&self) -> usize {
        let limits = &self.config.limits;
        let sessions = self.answered_sessions.min(limits.max_sessions);
        limits
            .max_unwritten_answers_per_session
            .saturating_mul(sessions + 1)
    }

    fn judge(
        &self,
        request: &Request<Vec<u8>>,
        named: &Named,
        headers: &mut HeaderReader<'_>,
        now: Instant,
    ) -> Result<Work, Refused> {
        if self.cseq_of(request).is_none() {
            return Err(refused(StatusCode::BadRequest, "no usable CSeq"));
        }
        if request.version() != Version::V2_0 {
            let why = "another version of RTSP";
            return Err(refused(StatusCode::RTSPVersionNotSupported, why));
        }
        let task = Task::of(request).ok_or_else(|| Refused {
            headers: vec![Task::public()],
            ..refused(StatusCode::NotImplemented, "not implemented")
        })?;
        self.check_required(headers)?;

        let session = match named {
            Named::Nothing => None,
            Named::Unreadable => return Err(NO_SESSION),
            Named::Session(id) => Some(self.session_named(id).ok_or(NO_SESSION)?),
        };
        match task {
            Task::Options => Ok(Work::Nothing),
            Task::Notify => {
                let session = session.ok_or(NO_SESSION)?;
                let reason = headers.value(HeaderName::NotifyReason, NotifyReason::parse);
                match reason {
                    None => Err(refused(StatusCode::BadRequest, "no usable Notify-Reason")),
                    Some(NotifyReason::Extension(_)) => Err(refused(
                        StatusCode::NotificationReasonUnknown,
                        "unknown Notify-Reason",
                    )),
                    Some(reason) => {
                        let notification = Notification::read(reason, request, headers);
                        let about = self.request_of(session, &notification);
                        Ok(Work::Notify(session, notification.about(about)))
                    }
                }
            }
            Task::Redirect => {
                let scope = session.map_or(Scope::Connection, Scope::Session);
                let redirect = Redirect::read(request, headers, session.is_some(), now);
                Ok(Work::Redirect(scope, redirect))
            }
            Task::Teardown => {
                let scope = match (session, request.request_uri()) {
                    (Some(session), Some(uri)) if self.is_one_of_several(session, uri) => {
                        return Err(refused(
                            StatusCode::OnlyAggregateOperationAllowed,
                            "for one stream of several",
                        ));
                    }
                    (Some(session), _) => Scope::Session(session),
                    (None, None) => Scope::Connection,
                    (None, Some(_)) => return Err(NO_SESSION),
                };
                Ok(Work::Teardown(scope, ServerTeardown::read(headers)))
            }
        }
    }

    /// Every feature in `Require` has to be one the host announces (RFC 7826 §18.43).
    fn check_required(&self, headers: &HeaderReader<'_>) -> Result<(), Refused> {
        let required = match headers.strict(HeaderName::Require, Require::parse) {
            None => return Ok(()),
            Some(None) => return Err(refused(StatusCode::BadRequest, "no usable Require")),
            Some(Some(required)) => required,
        };
        let has = self
            .config
            .supported
            .as_ref()
            .map_or(&[][..], Supported::tags);
        let lacking = required.tags().iter().filter(|tag| !has.contains(tag));
        match Unsupported::new(lacking.cloned()) {
            Ok(unsupported) => Err(Refused {
                headers: vec![(headers::UNSUPPORTED, unsupported.to_string())],
                ..refused(
                    StatusCode::OptionNotSupported,
                    "a required feature is missing",
                )
            }),
            Err(_) => Ok(()),
        }
    }

    fn cseq_of(&self, request: &Request<Vec<u8>>) -> Option<CSeq> {
        self.cseq(request.header(&headers::CSEQ)?.as_str())
    }

    pub(super) fn session_named(&self, id: &SessionToken) -> Option<SessionKey> {
        let mut sessions = self.sessions.iter();
        let (key, _) = sessions.find(|(_, entry)| entry.id.as_ref() == Some(id))?;
        Some(*key)
    }

    fn request_of(
        &self,
        session: SessionKey,
        notification: &Notification,
    ) -> Option<super::RequestId> {
        let cseq = notification.request_status()?.cseq();
        let (played, request) = self.sessions.get(&session)?.played?;
        (played == cseq).then_some(request)
    }

    fn is_one_of_several(&self, session: SessionKey, uri: &Url) -> bool {
        self.sessions.get(&session).is_some_and(|entry| {
            let streams = entry.ledger.believed().streams;
            streams.len() > 1 && streams.iter().any(|stream| **stream == *uri)
        })
    }

    /// Writes the answer, in the version of the request (RFC 7826 App. H).
    fn reply(
        &mut self,
        request: &Request<Vec<u8>>,
        status: StatusCode,
        extra: Headers,
        named: &Named,
        now: Instant,
    ) -> crate::Result<()> {
        const TEXT: &str = "text/plain";
        const VERSIONS: &str = "This client speaks RTSP/2.0 only.\r\n";
        let mut response = Response::builder(request.version(), status.to_wire())
            .header(headers::USER_AGENT, self.config.user_agent.clone());
        if let Some(cseq) = self.cseq_of(request) {
            response = response.header(headers::CSEQ, cseq.to_string());
        }
        if let Some(date) = self.date(now) {
            response = response.header(headers::DATE, date.to_string());
        }
        for (name, value) in extra {
            response = response.header(name, value);
        }
        for (name, value) in echoed(request, &self.config) {
            response = response.header(name, value);
        }
        // §13.7.1 has the header say that the session still exists.
        let is_over = status == StatusCode::SessionNotFound
            || status.is_success() && Task::of(request) == Some(Task::Teardown);
        if let Named::Session(id) = named
            && !is_over
        {
            response = response.header(headers::SESSION, Session::new(id.clone()).to_string());
        }
        let body = if status == StatusCode::RTSPVersionNotSupported {
            response = response.header(headers::CONTENT_TYPE, TEXT);
            VERSIONS.into()
        } else {
            Vec::new()
        };
        let message = Message::from(response.build(body));
        let bytes = RequestBytes::new(serialize(&message)?);
        self.unwritten_answers += 1;
        self.writes.push_back(Outbound {
            bytes,
            is_answer: true,
            sent: None,
        });
        Ok(())
    }

    fn perform(&mut self, work: Work, now: Instant) {
        match work {
            Work::Nothing => {}
            Work::Notify(session, notification) => self.events.push_back(Event::Notified {
                session,
                notification: Box::new(notification),
            }),
            Work::Redirect(scope, redirect) => {
                let due = redirect.due();
                let location = redirect.location().cloned();
                self.events.push_back(Event::Redirected {
                    session: scope.session(),
                    redirect: Box::new(redirect),
                });
                let at = match due {
                    RedirectDue::Immediately => return self.redirect_now(scope, location, now),
                    RedirectDue::At(at) => Some(at),
                    RedirectDue::Never => None,
                };
                self.schedule(scope, at.map(|at| Schedule { at, location }));
            }
            Work::Teardown(scope, teardown) => {
                self.events.push_back(Event::TornDownByServer {
                    session: scope.session(),
                    teardown: Box::new(teardown),
                });
                self.end_all(scope, SessionEnd::TerminatedByServer, None);
                if matches!(scope, Scope::Connection) {
                    self.close_with(Disconnect::ServerTerminates);
                }
            }
        }
    }

    fn end_all(&mut self, scope: Scope, reason: SessionEnd, location: Option<Location>) {
        let sessions = match scope {
            Scope::Session(session) => vec![session],
            Scope::Connection => {
                let managed = self.sessions.iter().filter(|(_, entry)| entry.is_managed());
                managed.map(|(key, _)| *key).collect()
            }
        };
        for session in sessions {
            self.end(session, reason, location.clone());
        }
    }

    // --- Redirections -------------------------------------------------------

    /// The server takes its 200 for the end of the sessions, so there is nothing to tear down.
    fn redirect_now(&mut self, scope: Scope, location: Option<Location>, now: Instant) {
        let _ = now;
        self.end_all(scope, SessionEnd::Redirected, location);
        if matches!(scope, Scope::Connection) {
            self.close_with(Disconnect::Redirected);
            return;
        }
        if let Some(connection) = &mut self.connection {
            connection.leaving = true;
        }
    }

    /// The last word of the server counts, for one session or for all of them.
    fn schedule(&mut self, scope: Scope, schedule: Option<Schedule>) {
        match scope {
            Scope::Session(session) => {
                if let Some(entry) = self.sessions.get_mut(&session) {
                    entry.redirect = schedule;
                }
            }
            Scope::Connection => {
                let managed = self
                    .sessions
                    .values_mut()
                    .filter(|entry| entry.is_managed());
                managed.for_each(|entry| entry.redirect = None);
                if let Some(connection) = &mut self.connection {
                    connection.redirect = schedule;
                }
            }
        }
    }

    /// The redirection that ends a session: its own, else that of the connection it is on.
    fn redirect_of<'s>(&'s self, entry: &'s Entry) -> Option<&'s Schedule> {
        let shared = || {
            let connection = self.connection.as_ref().filter(|_| entry.is_managed())?;
            connection.redirect.as_ref()
        };
        entry.redirect.as_ref().or_else(shared)
    }

    /// When the next redirection takes effect. One of the connection counts once: `leaving` says that
    /// it has.
    pub(super) fn redirect_due(&self) -> Option<Instant> {
        let sessions = self
            .sessions
            .values()
            .filter_map(|entry| self.redirect_of(entry));
        let connection = self
            .connection
            .as_ref()
            .filter(|connection| !connection.leaving);
        let own = connection.and_then(|connection| connection.redirect.as_ref());
        sessions.chain(own).map(|schedule| schedule.at).min()
    }

    /// Ends every session whose redirection is due, and tells the server so while there is a connection
    /// (RFC 7826 App. B, "RedP reached").
    pub(super) fn end_redirected(&mut self, now: Instant) {
        let sessions = self.sessions.iter();
        let due: Vec<_> = sessions
            .filter_map(|(key, entry)| Some((*key, self.redirect_of(entry)?)))
            .filter(|(_, schedule)| schedule.at <= now)
            .map(|(key, schedule)| (key, schedule.location.clone()))
            .collect();
        let has_ended = !due.is_empty();
        for (session, location) in due {
            self.leave(session, now);
            self.end(session, SessionEnd::Redirected, location);
        }
        if let Some(connection) = &mut self.connection {
            let schedule = connection.redirect.as_ref();
            connection.leaving |= has_ended || schedule.is_some_and(|schedule| schedule.at <= now);
        }
    }

    /// A redirection of the connection goes on for its sessions when the connection breaks.
    pub(super) fn keep_schedule(&mut self, connection: &Connection) {
        for entry in self
            .sessions
            .values_mut()
            .filter(|entry| entry.is_managed())
        {
            if entry.redirect.is_none() {
                entry.redirect.clone_from(&connection.redirect);
            }
        }
    }

    /// Closes a connection that a redirection has left without a session and without a request, as
    /// RFC 7826 §13.10 wants it.
    pub(super) fn close_if_left(&mut self, now: Instant) {
        let _ = now;
        let is_left = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.leaving && connection.pending.is_empty());
        if !is_left || self.sessions.values().any(|entry| entry.id.is_some()) {
            return;
        }
        self.close_with(Disconnect::Redirected);
    }
}

/// The headers of a request that its answer has to repeat or to answer (RFC 7826 §18.38, §18.51,
/// §18.53).
fn echoed(request: &Request<Vec<u8>>, config: &ClientConfig) -> Headers {
    let limits = &config.limits.header;
    let text = |name: &WireName| request.header(name).map(|value| value.as_str());
    let mut echoed = Headers::new();
    if text(&headers::SUPPORTED).is_some() {
        let supported = config.supported.as_ref().map(ToString::to_string);
        echoed.push((headers::SUPPORTED, supported.unwrap_or_default()));
    }
    let proxies = text(&headers::PROXY_SUPPORTED)
        .and_then(|value| ProxySupported::parse(value, limits, Reading::BestEffort).ok());
    if let Some(proxies) = proxies {
        echoed.push((headers::PROXY_SUPPORTED, proxies.value().to_string()));
    }
    let timestamp = text(&headers::TIMESTAMP)
        .and_then(|value| Timestamp::parse(value, limits, Reading::BestEffort).ok());
    if let Some(timestamp) = timestamp {
        echoed.push((headers::TIMESTAMP, timestamp.value().to_string()));
    }
    echoed
}
