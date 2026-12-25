//! The requests of the server and their answers (RFC 7826 §10.2). A request goes out at once or never:
//! nothing waits for a client to come back.

use std::collections::{BTreeMap, BTreeSet};

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, LimitExceeded, WireError};
use broadcast_core::stage::Instant;
use rtsp_types::headers;
use rtsp_types::{Message, Request, Version};
use url::Url;

use super::answer::Headers;
use super::connection::{Consequence, Unanswered};
use super::event::{
    ConnectionEnd, ConnectionId, NoAnswer, ServerError, ServerEvent, ServerRequestId, SessionHandle,
};
use super::inlet::Head;
use super::request::{
    ConnectionRedirect, News, Notice, ServerMethod, ServerRequestError, SessionRedirect,
};
use super::session::{Session, Stream, canonical};
use super::{Server, wide};
use crate::StatusCode;
use crate::start_version::Family;
use crate::v2::{
    CSeq, HeaderLimits, HeaderName, MediaRange, Reading, RtpInfo, Security,
    Session as SessionHeader, SessionEnd, SessionEvent, TerminateReason,
};

/// A request that is about to be written.
struct Outline {
    method: ServerMethod,
    /// `None` for `*`.
    uri: Option<Url>,
    session: Option<SessionHandle>,
    headers: Headers,
    needs_date: bool,
    consequence: Consequence,
}

impl ServerMethod {
    fn to_wire(self) -> rtsp_types::Method {
        match self {
            Self::PlayNotify => rtsp_types::Method::PlayNotify,
            Self::Redirect => rtsp_types::Method::Redirect,
            Self::Teardown => rtsp_types::Method::Teardown,
        }
    }
}

/// Whether `rtp_info` has every one of `streams` and no other.
fn names_exactly(rtp_info: &RtpInfo, request_uri: &Url, streams: &[&Stream]) -> bool {
    let mut named = BTreeSet::new();
    for stream in rtp_info.streams() {
        let Ok(uri) = stream.resolve(request_uri) else {
            return false;
        };
        named.insert(canonical(&uri));
    }
    named == streams.iter().map(|stream| stream.place.clone()).collect()
}

/// Whether there is a range in every format of the media (§18.30).
fn covers(session: &Session, range: &MediaRange) -> bool {
    session.media_formats.formats().iter().all(|format| {
        let mut ranges = range.ranges().iter();
        ranges.any(|range| range.format() == *format)
    })
}

/// What depends on the session.
fn check_news(session: &Session, news: &News, uri: &Url) -> Result<(), ServerRequestError> {
    let format = news.range().format();
    let fits = match (news, &session.played) {
        (News::EndOfStream { .. }, Some(played)) => played.format == format,
        _ => session.is_readable(&format),
    };
    if !fits {
        return Err(ServerRequestError::RangeFormat);
    }
    if let Some(rtp_info) = news.rtp_info() {
        let is_meant = |entry: &&Stream| news.stream().is_none_or(|only| entry.handle == only);
        let streams: Vec<_> = session.streams.iter().filter(is_meant).collect();
        if !names_exactly(rtp_info, uri, &streams) {
            return Err(ServerRequestError::Streams);
        }
    }
    match (news, news.media()) {
        (_, Some((_, range))) if !covers(session, range) => {
            Err(ServerRequestError::Missing(HeaderName::MediaRange))
        }
        // §13.5.3: both "MUST be included" for time-progressing content.
        (News::Scale { .. }, None) if session.properties.is_time_progressing() => {
            Err(ServerRequestError::Missing(HeaderName::MediaProperties))
        }
        _ => Ok(()),
    }
}

impl Server {
    // --- Requests to the client ---------------------------------------------

    /// Tells the client of a session that plays what happened to its media, by PLAY_NOTIFY (RFC 7826
    /// §13.5). The answer comes as [`ServerEvent::Answered`] or [`ServerEvent::Unanswered`].
    ///
    /// What the notice says holds from now on, whether the client answers or not: new media properties,
    /// a new scale. After the end of all the media the time of the session counts, also over the
    /// connection that carried it: a client that is silent is forgotten.
    ///
    /// # Errors
    /// Nothing was sent and nothing has changed. [`ServerError::UnknownSession`],
    /// [`ServerError::UnknownStream`] for a stream of another session, [`ServerError::NoConnection`],
    /// [`ServerError::SessionNotPlaying`], [`ServerError::NoWallClock`] for a notice other than the end
    /// of the stream, [`ServerError::Request`] when the notice does not fit the session,
    /// [`ServerError::Limit`] over
    /// [`Rtsp2ServerLimits::max_unanswered_requests_per_session`](super::Rtsp2ServerLimits::max_unanswered_requests_per_session),
    /// and [`ServerError::NumbersUsedUp`].
    pub fn notify(
        &mut self,
        session: SessionHandle,
        notice: &Notice,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let news = &notice.0;
        let (connection, entry) = self.reach(session)?;
        let is_allowed = entry
            .state
            .on_event(entry.streams.len(), SessionEvent::PlayNotify);
        let played = entry.played.as_ref().filter(|_| is_allowed.is_ok());
        let played = played.ok_or(ServerError::SessionNotPlaying(session))?;
        let uri = match news.stream() {
            Some(handle) => {
                let stream = entry.streams.iter().find(|stream| stream.handle == handle);
                Some(&stream.ok_or(ServerError::UnknownStream(handle))?.uri)
            }
            None => entry.control_uri(),
        };
        let uri = uri.ok_or(ServerError::UnknownSession(session))?.clone();
        check_news(entry, news, &uri)?;
        let is_whole = news.stream().is_none() || entry.streams.len() == 1;
        let outline = Outline {
            method: ServerMethod::PlayNotify,
            uri: Some(uri),
            session: Some(session),
            headers: news.headers(played.cseq, played.scale),
            needs_date: !matches!(news, News::EndOfStream { .. }),
            consequence: Consequence::None,
        };
        let request = self.request(connection, outline, now)?;
        if let Some(entry) = self.sessions.get_mut(&session) {
            if let Some((properties, _)) = news.media() {
                entry.properties = properties.clone();
            }
            if let (News::Scale { scale, .. }, Some(played)) = (news, &mut entry.played) {
                played.scale = *scale;
            }
        }
        // From here on it is what the client does that counts.
        if is_whole && matches!(news, News::EndOfStream { .. }) {
            self.credit_media(session, now);
        }
        Ok(request)
    }

    /// Sends the client of a session elsewhere, by REDIRECT (RFC 7826 §13.10).
    ///
    /// Without a `time` in its reason the client leaves at once: the session ends
    /// ([`SessionEnd::Redirected`]) when it has said yes, and also when it does not answer in time, as
    /// the RFC allows so that nobody gains by not answering, unless the client uses it over another
    /// connection by then. One that the host has not [taken](Self::poll) after the whole
    /// [`response_limit`](super::Rtsp2ServerTimings::response_limit) is taken back
    /// ([`NoAnswer::NotWritten`]), and the session goes on. If it says no the session goes on. With a
    /// `time` the client tears the session down when that has come; until then the session goes on.
    /// Whether a client that has not done so by then is [ended](Self::terminate) is the host's.
    ///
    /// # Errors
    /// Nothing was sent and nothing has changed. [`ServerError::UnknownSession`],
    /// [`ServerError::NoConnection`], [`ServerError::NoWallClock`], and [`ServerError::Limit`] and
    /// [`ServerError::NumbersUsedUp`] as for [`notify`](Self::notify).
    pub fn redirect(
        &mut self,
        session: SessionHandle,
        redirect: &SessionRedirect,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let (connection, entry) = self.reach(session)?;
        let outline = Outline {
            method: ServerMethod::Redirect,
            uri: entry.control_uri().cloned(),
            session: Some(session),
            headers: redirect.headers(),
            needs_date: true,
            consequence: if redirect.is_immediate() {
                Consequence::EndSession(session)
            } else {
                Consequence::None
            },
        };
        self.request(connection, outline, now)
    }

    /// Sends a client elsewhere with every session it controls over `connection`, by REDIRECT without a
    /// session (RFC 7826 §13.10). It may have none.
    ///
    /// It is as for [`redirect`](Self::redirect), for all of them and for the connection, which the
    /// server closes in the end ([`ConnectionEnd::Redirected`]).
    ///
    /// # Errors
    /// Nothing was sent and nothing has changed. [`ServerError::UnknownConnection`],
    /// [`ServerError::ConnectionEnding`], [`ServerError::NeedsTls`] for a connection without TLS that
    /// controls a session made over TLS, [`ServerError::NoWallClock`], and [`ServerError::Limit`] and
    /// [`ServerError::NumbersUsedUp`] as for [`notify`](Self::notify).
    pub fn redirect_connection(
        &mut self,
        connection: ConnectionId,
        redirect: &ConnectionRedirect,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let outline = Outline {
            method: ServerMethod::Redirect,
            uri: None,
            session: None,
            headers: redirect.headers(),
            needs_date: true,
            consequence: if redirect.is_immediate() {
                Consequence::EndConnection
            } else {
                Consequence::None
            },
        };
        self.request(connection, outline, now)
    }

    /// Ends a session and tells the client, by TEARDOWN (RFC 7826 §13.7.2). The session is over when
    /// this returns ([`SessionEnd::TerminatedByServer`]), whatever the client says to it. A request in
    /// it that the host has not answered is [`ServerEvent::Cancelled`].
    ///
    /// This is also how a host ends a session that is alive and does nothing, with the reason
    /// `Session-Timeout`. RFC 7826 §13.7.2 does not recommend it before ten times the session timeout.
    ///
    /// # Errors
    /// Nothing was sent and nothing has changed. [`ServerError::UnknownSession`],
    /// [`ServerError::NoConnection`], in which case [`forget`](Self::forget) ends it without telling,
    /// [`ServerError::NoWallClock`] for a `reason` with a time, and [`ServerError::NumbersUsedUp`].
    /// Never [`ServerError::Limit`]: however little a client answers, its sessions can be ended.
    pub fn terminate(
        &mut self,
        session: SessionHandle,
        reason: &TerminateReason,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let (connection, entry) = self.reach(session)?;
        let outline = Outline {
            uri: entry.control_uri().cloned(),
            session: Some(session),
            ..Self::teardown_outline(reason, Consequence::None)
        };
        let request = self.request(connection, outline, now)?;
        self.drop_session(session, now);
        self.tell_end(session, SessionEnd::TerminatedByServer);
        self.run_ready(now);
        Ok(request)
    }

    /// Ends every session that is controlled over `connection`, and every request on it, by one TEARDOWN
    /// (RFC 7826 §13.7.2). The sessions are over when this returns, and nothing the client asks from now
    /// on is looked at. The server closes the connection when the client has answered, or did not in time
    /// ([`ConnectionEnd::Terminated`]).
    ///
    /// # Errors
    /// Nothing was sent and nothing has changed. [`ServerError::UnknownConnection`],
    /// [`ServerError::ConnectionEnding`], [`ServerError::NeedsTls`] as for
    /// [`redirect_connection`](Self::redirect_connection), and the rest as for
    /// [`terminate`](Self::terminate).
    pub fn terminate_connection(
        &mut self,
        connection: ConnectionId,
        reason: &TerminateReason,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let outline = Self::teardown_outline(reason, Consequence::Close);
        let request = self.request(connection, outline, now)?;
        self.end_all_on(connection, SessionEnd::TerminatedByServer, now);
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.is_leaving = true;
        }
        self.go_on(connection, now);
        Ok(request)
    }

    fn teardown_outline(reason: &TerminateReason, consequence: Consequence) -> Outline {
        Outline {
            method: ServerMethod::Teardown,
            uri: None,
            session: None,
            headers: vec![(headers::TERMINATE_REASON, reason.to_string())],
            // §18.52: a time says nothing to a client that does not know the time of the server.
            needs_date: reason.time().is_some(),
            consequence,
        }
    }

    /// The connection a request of a session goes to (§10.2: "the most recently used").
    fn reach(&self, session: SessionHandle) -> Result<(ConnectionId, &Session), ServerError> {
        let entry = self.sessions.get(&session);
        let entry = entry.ok_or(ServerError::UnknownSession(session))?;
        let entry_security = entry.security;
        let is_reachable = |connection: &ConnectionId| {
            let connection = self.connections.get(connection);
            // §19.3.1: what is about a session made over TLS goes over TLS, or not at all.
            let is_safe = |entry: &&super::connection::Connection| {
                entry.security == Security::Tls || entry_security != Security::Tls
            };
            connection
                .filter(is_safe)
                .is_some_and(super::connection::Connection::is_reachable)
        };
        let connection = entry.connection.filter(is_reachable);
        let connection = connection.ok_or(ServerError::NoConnection(session))?;
        Ok((connection, entry))
    }

    fn request(
        &mut self,
        connection: ConnectionId,
        outline: Outline,
        now: Instant,
    ) -> Result<ServerRequestId, ServerError> {
        let Some(entry) = self.connections.get(&connection) else {
            self.after_close(connection)?;
            return Err(ServerError::ConnectionEnding(connection));
        };
        if !entry.is_reachable() {
            return Err(ServerError::ConnectionEnding(connection));
        }
        if outline.session.is_none() {
            self.check_security(connection)?;
        }
        self.check_room(&entry.unanswered, &outline)?;
        let cseq = entry.next_cseq;
        let cseq = cseq.ok_or(ServerError::NumbersUsedUp(connection))?;
        let write = entry.next_write();
        let date = self.date(now);
        if outline.needs_date && date.is_none() {
            return Err(ServerError::NoWallClock);
        }
        let session = outline.session.and_then(|key| self.sessions.get(&key));
        let session = session.map(|session| SessionHeader::new(session.token.clone()));

        let common = [
            Some((headers::CSEQ, cseq.to_string())),
            Some((headers::SERVER, self.config.server_header.clone())),
            date.map(|date| (headers::DATE, date.to_string())),
            session.map(|session| (headers::SESSION, session.to_string())),
        ];
        let mut request = Request::builder(outline.method.to_wire(), Version::V2_0);
        if let Some(uri) = outline.uri {
            request = request.request_uri(uri);
        }
        for (name, value) in common.into_iter().flatten().chain(outline.headers) {
            request = request.header(name, value);
        }
        let bytes = crate::client::serialize(&Message::from(request.build(Vec::new())))?;
        if outline.method == ServerMethod::Teardown {
            self.displace(connection);
        }

        let id = ServerRequestId(self.next_request);
        self.next_request += 1;
        let unanswered = Unanswered {
            request: id,
            method: outline.method,
            session: outline.session,
            consequence: outline.consequence,
            write,
            waits_since: None,
            sent_at: now,
        };
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.next_cseq = cseq.next();
            entry.unanswered.insert(cseq, unanswered);
        }
        self.push_write(connection, bytes, false);
        self.reschedule(connection);
        Ok(id)
    }

    /// §19.3.1: a request for all of a connection is about every session on it, so each of them has to
    /// allow it as [`reach`](Self::reach) has it for one.
    fn check_security(&self, connection: ConnectionId) -> Result<(), ServerError> {
        let entry = self.connections.get(&connection);
        if entry.is_none_or(|entry| entry.security == Security::Tls) {
            return Ok(());
        }
        let is_secure = |key: &SessionHandle| {
            let session = self.sessions.get(key);
            session.is_some_and(|session| session.security == Security::Tls)
        };
        match self.managed_by(connection).into_iter().find(is_secure) {
            Some(session) => Err(ServerError::NeedsTls(session)),
            None => Ok(()),
        }
    }

    /// Whether there is room for a request. A TEARDOWN has its own, which is always there: see
    /// [`displace`](Self::displace).
    fn check_room(
        &self,
        unanswered: &BTreeMap<CSeq, Unanswered>,
        outline: &Outline,
    ) -> Result<(), LimitExceeded> {
        const REQUESTS: &str = "unanswered requests";
        if outline.method == ServerMethod::Teardown {
            return Ok(());
        }
        let limits = &self.config.limits;
        let others = || {
            let all = unanswered.values();
            all.filter(|entry| entry.method != ServerMethod::Teardown)
        };
        let own =
            |entry: &&Unanswered| outline.session.is_some() && entry.session == outline.session;
        let counts = [
            (
                others().filter(own).count(),
                limits.max_unanswered_requests_per_session,
            ),
            (others().count(), limits.max_unanswered_requests()),
        ];
        match counts.into_iter().find(|(count, limit)| count >= limit) {
            Some((count, limit)) => {
                let value = wide(count).saturating_add(1);
                Err(LimitExceeded::new(REQUESTS, wide(limit), value))
            }
            None => Ok(()),
        }
    }

    /// Makes room for a TEARDOWN by giving up the oldest one. Its session is over whatever the client
    /// says, so nothing depends on the answer.
    fn displace(&mut self, connection: ConnectionId) {
        let most = self.config.limits.max_unanswered_requests_per_session;
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let teardowns = entry.unanswered.iter();
        let teardowns = teardowns.filter(|(_, entry)| entry.method == ServerMethod::Teardown);
        if teardowns.clone().count() < most {
            return;
        }
        let oldest = teardowns.min_by_key(|(_, entry)| entry.request);
        let oldest = oldest.map(|(cseq, _)| *cseq);
        if let Some(oldest) = oldest.and_then(|cseq| entry.unanswered.remove(&cseq)) {
            self.tell_unanswered(connection, &oldest, NoAnswer::Displaced);
        }
    }

    // --- Answers ------------------------------------------------------------

    pub(super) fn on_response(&mut self, connection: ConnectionId, head: &Head, now: Instant) {
        let limits = &self.config.limits.engine.header;
        let read = read_answer(head, limits);
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let (cseq, status, family) = match read {
            Ok(read) => read,
            Err(why) => return self.pass_over(connection, why),
        };
        if !entry.unanswered.contains_key(&cseq) {
            const WHY: InvalidField = InvalidField::new("CSeq", "no request waits for it");
            return self.pass_over(connection, WHY);
        }
        // GStreamer 1.28.10 answers every request in RTSP/1.0. The number says what it answers.
        if family == Family::Rtsp1 {
            const WHY: InvalidField = InvalidField::new("status line", "in RTSP/1.0");
            self.pass_over(connection, WHY);
        }
        let entry = self.connections.get_mut(&connection);
        let Some(unanswered) = entry.map(|entry| &mut entry.unanswered) else {
            return;
        };
        if status.is_informational() {
            // §13.10 has a client that puts a REDIRECT off gain nothing by it, and a TEARDOWN has
            // happened already.
            let waiting = unanswered.get_mut(&cseq);
            if let Some(waiting) = waiting.filter(|w| w.method == ServerMethod::PlayNotify) {
                waiting.waits_since = Some(now);
                self.reschedule(connection);
            }
            return;
        }
        let Some(answered) = unanswered.remove(&cseq) else {
            return;
        };
        self.events.push_back(ServerEvent::Answered {
            request: answered.request,
            connection,
            session: answered.session,
            method: answered.method,
            status,
        });
        self.conclude(connection, answered.consequence, status.is_success(), now);
        self.reschedule(connection);
    }

    fn pass_over(&mut self, connection: ConnectionId, why: InvalidField) {
        const RESPONSE: &str = "RTSP response";
        let damage = Damage::new(
            DamageKind::MetadataSkipped,
            Severity::Informational,
            RESPONSE,
        )
        .with_cause(WireError::InvalidField(why));
        self.events.push_back(ServerEvent::Damage {
            connection,
            damage: Box::new(damage),
        });
    }

    /// Gives up the requests of a connection whose answers did not come in time. Whether there were
    /// any.
    pub(super) fn give_up_waiting(&mut self, connection: ConnectionId, now: Instant) -> bool {
        let timings = self.config.timings;
        let Some(entry) = self.connections.get_mut(&connection) else {
            return false;
        };
        if entry.answer_due(&timings).is_none_or(|due| due > now) {
            return false;
        }
        let is_stopped = entry.stopped_at.is_some();
        let is_late = |_: &CSeq, request: &mut Unanswered| {
            let due = request.due(&timings, is_stopped);
            due.is_some_and(|due| due <= now)
        };
        let late: Vec<_> = entry.unanswered.extract_if(.., is_late).collect();
        for (_, late) in late {
            let consequence = late.consequence;
            if late.waits_since.is_none()
                && matches!(
                    consequence,
                    Consequence::EndSession(_) | Consequence::EndConnection
                )
            {
                // Nobody was sent anywhere, and nobody shall be once this has been given up.
                self.withdraw(connection, late.write);
                self.tell_unanswered(connection, &late, NoAnswer::NotWritten);
                continue;
            }
            // A client that has gone on over another connection has not refused to answer on this one.
            let is_here = match consequence {
                Consequence::EndSession(session) => self.connection(session) == Some(connection),
                _ => true,
            };
            self.tell_unanswered(connection, &late, NoAnswer::TimedOut);
            self.conclude(connection, consequence, is_here, now);
        }
        true
    }

    pub(super) fn tell_unanswered(
        &mut self,
        connection: ConnectionId,
        unanswered: &Unanswered,
        reason: NoAnswer,
    ) {
        self.events.push_back(ServerEvent::Unanswered {
            request: unanswered.request,
            connection,
            session: unanswered.session,
            method: unanswered.method,
            reason,
        });
    }

    /// Does what depends on the answer. Whoever calls this has [`run_ready`](Self::run_ready) to run.
    fn conclude(
        &mut self,
        connection: ConnectionId,
        consequence: Consequence,
        has_agreed: bool,
        now: Instant,
    ) {
        match consequence {
            Consequence::EndSession(session)
                if has_agreed && self.sessions.contains_key(&session) =>
            {
                self.drop_session(session, now);
                self.tell_end(session, SessionEnd::Redirected);
            }
            Consequence::EndConnection
                if has_agreed && self.connections.contains_key(&connection) =>
            {
                self.end_all_on(connection, SessionEnd::Redirected, now);
                self.close(connection, ConnectionEnd::Redirected, now);
            }
            Consequence::Close if self.connections.contains_key(&connection) => {
                self.close(connection, ConnectionEnd::Terminated, now);
            }
            _ => {}
        }
    }

    /// The sessions a connection controls. One that a request names which was not looked at yet is one of
    /// them, since the client has sent it here (§10.2).
    fn managed_by(&self, connection: ConnectionId) -> BTreeSet<SessionHandle> {
        let Some(entry) = self.connections.get(&connection) else {
            return BTreeSet::new();
        };
        let limits = self.config.limits.engine.header;
        let named = entry.queue.iter().filter_map(|waiting| {
            let super::connection::Work::Request(request, requester) = &waiting.work else {
                return None;
            };
            self.named_session(connection, request, requester, &limits)
        });
        named.chain(entry.sessions.iter().copied()).collect()
    }

    /// Ends the requests of a connection and the sessions it controls.
    fn end_all_on(&mut self, connection: ConnectionId, reason: SessionEnd, now: Instant) {
        let sessions = self.managed_by(connection);
        self.drop_requests(connection, now);
        for session in sessions {
            self.drop_session(session, now);
            self.tell_end(session, reason);
        }
    }

    pub(super) fn end_named(&mut self, session: Option<SessionHandle>, now: Instant) {
        if let Some(session) = session {
            self.drop_session(session, now);
            self.tell_end(session, SessionEnd::TerminatedByServer);
        }
    }

    fn tell_end(&mut self, session: SessionHandle, reason: SessionEnd) {
        self.events
            .push_back(ServerEvent::SessionEnded { session, reason });
    }
}

type ReadAnswer = Result<(CSeq, StatusCode, Family), InvalidField>;

fn read_answer(head: &Head, limits: &HeaderLimits) -> ReadAnswer {
    const STATUS: InvalidField = InvalidField::new("status line", "not one of RTSP/2.0");
    const CSEQ: InvalidField = InvalidField::new("CSeq", "missing or no number");
    let (status, family) = head.status().ok_or(STATUS)?;
    let value = CSeq::HEADER.join_lines(head.values(CSeq::HEADER.name()));
    let cseq = value.and_then(|value| CSeq::parse(value, limits, Reading::Strict));
    Ok((*cseq.map_err(|_| CSEQ)?.value(), status, family))
}
