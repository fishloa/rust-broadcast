//! What a request asks for, and whether RFC 7826 allows it. Nothing changes here but which connection
//! a session belongs to, and the session itself in a TEARDOWN.

use core::net::SocketAddr;

use broadcast_auth::{AuthResult, RequestContext};
use broadcast_core::stage::Instant;
use rtsp_types::headers;
use url::Url;

use super::config::{ServerConfig, SessionAccess};
use super::connection::{Ask, Connection, SetupAsk};
use super::event::{RequestUri, Requester, ServerEvent, SessionHandle, StreamHandle, Ticket};
use super::inlet::Received;
use super::reply::{Reply, is_implemented, public};
use super::session::{Session, canonical, pipeline_number};
use super::{ConnectionId, Server};
use crate::lex::scan;
use crate::v2::condition::{Conditions, Purpose};
use crate::v2::parameters::is_text_parameters;
use crate::v2::{
    AcceptRanges, AddressPair, CSeq, Delivery, FeatureTag, HeaderError, HeaderLimits, HeaderName,
    Host, IfMatch, IfModifiedSince, IfNoneMatch, ParameterError, ParameterName, Parsed,
    RangeFormat, Reading, Require, Route, Scale, Security, SeekStyle, Session as SessionHeader,
    SessionEnd, SessionEvent, SessionState, Speed, Target, TextParameters, TimeRange, Timestamp,
    TransportOffer, TransportSpec, Unsupported,
};
use crate::{Method, StatusCode};

const SCHEMES: [&str; 2] = ["rtsp", "rtsps"];
/// RFC 7826 §4.2 has a server answer 501 to it.
const UNRELIABLE_SCHEME: &str = "rtspu";

pub(super) enum Step {
    Reply(Reply),
    Ask(Ask, Box<ServerEvent>),
    /// The session is busy with a request that came over another connection.
    Blocked(SessionHandle),
}

type Decision = Result<Step, Reply>;

fn reply(reply: Reply) -> Decision {
    Ok(Step::Reply(reply))
}

fn ask(ask: Ask, event: ServerEvent) -> Decision {
    Ok(Step::Ask(ask, Box::new(event)))
}

/// The value of a header the request may have. RFC 7826 §5.2 joins its lines.
fn read<T>(
    request: &Received,
    header: HeaderName,
    parse: impl FnOnce(Vec<u8>) -> Result<Parsed<T>, HeaderError>,
) -> Result<Option<T>, Reply> {
    let mut lines = request.head.values(header.name()).peekable();
    if lines.peek().is_none() {
        return Ok(None);
    }
    let parsed = header.join_lines(lines).and_then(parse)?;
    Ok(Some(parsed.into_parts().0))
}

macro_rules! read {
    ($request:expr, $limits:expr, $ty:ty) => {
        read($request, <$ty>::HEADER, |value| {
            <$ty>::parse(value, $limits, Reading::Strict)
        })
    };
}

fn mandatory<T>(header: HeaderName, value: Option<T>) -> Result<T, Reply> {
    value.ok_or_else(|| Reply::bad_request(&format!("{header}: missing")))
}

/// §18.24 to §18.26.
fn conditions(
    request: &Received,
    purpose: Purpose,
    limits: &HeaderLimits,
) -> Result<Conditions, Reply> {
    let if_match = read!(request, limits, IfMatch)?;
    let if_none_match = read!(request, limits, IfNoneMatch)?;
    let if_modified_since = read!(request, limits, IfModifiedSince)?;
    Conditions::new(purpose, if_match, if_none_match, if_modified_since)
        .ok_or_else(|| Reply::bad_request("If-Match beside If-None-Match"))
}

/// The session a request is about.
struct Context {
    session: Option<SessionHandle>,
    /// The `Pipelined-Requests` that led to it, or that a new one is to be bound to.
    pipeline: Option<u64>,
}

/// The request URI without user information and fragment, `None` for `*`.
fn request_uri(request: &Received) -> Result<Option<Url>, Reply> {
    let Some(uri) = &request.uri else {
        return match request.method {
            Method::Options => Ok(None),
            _ => Err(Reply::bad_request("* is for OPTIONS only")),
        };
    };
    if uri.scheme() == UNRELIABLE_SCHEME {
        return Err(Reply::not_implemented());
    }
    let is_ours = SCHEMES.contains(&uri.scheme()) && uri.has_host();
    let mut uri = is_ours
        .then(|| broadcast_auth::strip_userinfo(uri).ok())
        .flatten()
        .ok_or_else(|| Reply::bad_request("not an RTSP URI with a host"))?;
    uri.set_fragment(None);
    Ok(Some(uri))
}

/// Who may come in over one connection.
pub(super) struct Gate<'a> {
    pub(super) config: &'a ServerConfig,
    pub(super) needs_tls: bool,
    pub(super) peer: SocketAddr,
    pub(super) security: Security,
}

impl Gate<'_> {
    /// Looks at a head by itself, before its body or anything else is kept: whether it is a request
    /// that can be answered, and who sends it.
    pub(super) fn admit(&self, request: &Received) -> Result<Requester, Reply> {
        let limits = &self.config.limits.engine.header;
        mandatory(HeaderName::CSeq, read!(request, limits, CSeq)?)?;
        read!(request, limits, Timestamp)?;
        request_uri(request)?;
        let user = self.user(request)?;
        Ok(Requester {
            peer: self.peer,
            user,
        })
    }

    fn user(&self, request: &Received) -> Result<Option<String>, Reply> {
        let Some(verifier) = &self.config.verifier else {
            return Ok(None);
        };
        if self.needs_tls && self.security != Security::Tls {
            return Err(
                Reply::new(StatusCode::Forbidden).because("credentials are taken over TLS only")
            );
        }
        let fields: Vec<_> = request
            .head
            .fields()
            .filter_map(|(name, value)| Some((name, scan::unfold(value)?)))
            .collect();
        let fields: Vec<_> = fields
            .iter()
            .map(|(name, value)| (*name, &**value))
            .collect();
        let context = RequestContext::new(request.method.as_str(), request.written_uri())
            .with_headers(&fields)
            .with_peer_addr(self.peer);
        match verifier.verify(&context) {
            AuthResult::Ok => Ok(verifier.user(&context)),
            outcome => Err(Reply::unauthorized(outcome, || {
                verifier.challenge_for(&context)
            })),
        }
    }
}

impl Server {
    pub(super) fn decide(
        &mut self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        now: Instant,
    ) -> Decision {
        #[cfg(test)]
        {
            self.decisions += 1;
        }
        let limits = self.config.limits.engine.header;
        if !is_implemented(&request.method) {
            return Err(Reply::not_implemented());
        }
        read!(request, &limits, crate::v2::Connection)?;

        let context = match request.method {
            // §18.49 has no Session in DESCRIBE, and one that is there is ignored (§18).
            Method::Describe => Ok(Context {
                session: None,
                pipeline: None,
            }),
            _ => self.context(ticket.connection, request, requester, &limits),
        };
        let session = context.as_ref().ok().and_then(|context| context.session);
        if let Some(session) = session {
            self.hear(session, now);
            let entry = self.sessions.get(&session);
            if entry.is_some_and(|entry| {
                entry.busy.is_some() || entry.turn.is_some_and(|turn| turn != ticket.connection)
            }) {
                return Ok(Step::Blocked(session));
            }
            self.attach(session, ticket.connection, now);
        }
        let decision = self
            .check_features(request, &limits)
            .and(context)
            .and_then(|context| self.dispatch(ticket, request, requester, &context, &limits, now));
        decision.map_err(|refusal| refusal.in_session(session))
    }

    /// The session a request names, or is led to by its pipeline.
    pub(super) fn named_session(
        &self,
        connection: ConnectionId,
        request: &Received,
        requester: &Requester,
        limits: &HeaderLimits,
    ) -> Option<SessionHandle> {
        // §18.49 has no Session in DESCRIBE, and one that is there is ignored (§18).
        if request.method == Method::Describe {
            return None;
        }
        let context = self.context(connection, request, requester, limits);
        context.ok()?.session
    }

    fn check_features(&self, request: &Received, limits: &HeaderLimits) -> Result<(), Reply> {
        let Some(required) = read!(request, limits, Require)? else {
            return Ok(());
        };
        let lacking = required.tags().iter().filter(|tag| !self.config.has(tag));
        match Unsupported::new(lacking.cloned()) {
            Ok(lacking) => {
                Err(Reply::new(StatusCode::OptionNotSupported).with(headers::UNSUPPORTED, lacking))
            }
            Err(_) => Ok(()),
        }
    }

    /// §18.49, §18.33. A `Session` that is not one of ours is 454, whatever is wrong with it
    /// (§17.4.18).
    fn context(
        &self,
        connection: ConnectionId,
        request: &Received,
        requester: &Requester,
        limits: &HeaderLimits,
    ) -> Result<Context, Reply> {
        let not_found = |_| Reply::new(StatusCode::SessionNotFound);
        let named = read(request, HeaderName::Session, |value| {
            SessionHeader::parse(value, limits, Reading::BestEffort)
        });
        if let Some(named) = named.map_err(not_found)? {
            let session = self.tokens.get(named.id()).copied();
            let session = session.filter(|session| self.is_open_to(*session, requester));
            return Ok(Context {
                session: Some(session.ok_or_else(|| Reply::new(StatusCode::SessionNotFound))?),
                pipeline: None,
            });
        }
        let mut lines = request.head.values(HeaderName::PipelinedRequests.name());
        let Some(line) = lines.next() else {
            return Ok(Context {
                session: None,
                pipeline: None,
            });
        };
        let number = pipeline_number(line).filter(|_| lines.next().is_none());
        let number =
            number.ok_or_else(|| Reply::bad_request("Pipelined-Requests: not a number"))?;
        let binding = (requester.user.clone(), number);
        let entry = self.connections.get(&connection);
        let session = entry.and_then(|entry| entry.pipelines.get(&binding).copied());
        Ok(Context {
            session,
            pipeline: Some(number),
        })
    }

    /// §21.1: "only allow the authenticated client creating the session to access that session". To
    /// anybody else it is not there.
    fn is_open_to(&self, session: SessionHandle, requester: &Requester) -> bool {
        let ip = |requester: &Requester| requester.peer.ip().to_canonical();
        self.sessions.get(&session).is_some_and(|session| {
            session.owner.user == requester.user
                && (self.config.session_access != SessionAccess::SameAddress
                    || ip(&session.owner) == ip(requester))
        })
    }

    /// §10.2: the connection that was used last is the one of the session.
    fn attach(&mut self, session: SessionHandle, connection: ConnectionId, now: Instant) {
        let Some(entry) = self.sessions.get_mut(&session) else {
            return;
        };
        let before = entry.connection.replace(connection);
        if before == Some(connection) {
            return;
        }
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.sessions.insert(session);
        }
        if let Some(before) = before {
            self.leave(session, before, now);
        }
    }

    fn dispatch(
        &mut self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        context: &Context,
        limits: &HeaderLimits,
        now: Instant,
    ) -> Decision {
        let Some(uri) = request_uri(request)? else {
            return reply(Reply::ok(context.session).with(headers::PUBLIC, public()));
        };
        match request.method {
            Method::Options => self.options(ticket, requester, uri, context),
            Method::Describe => {
                let conditions = conditions(request, Purpose::Describe, limits)?;
                ask(
                    Ask::Describe(conditions.clone()),
                    ServerEvent::Describe {
                        request: ticket,
                        from: requester.clone(),
                        uri: RequestUri(uri),
                        accept: accept(request),
                        conditions,
                    },
                )
            }
            Method::Setup => self.setup(ticket, request, requester, uri, context, limits),
            Method::Play => self.play(ticket, request, requester, &uri, context, limits),
            Method::Pause => self.pause(ticket, requester, &uri, context),
            Method::Teardown => self.teardown(&uri, context, now),
            Method::GetParameter => {
                self.get_parameter(ticket, request, requester, uri, context, limits)
            }
            _ => self.set_parameter(ticket, request, requester, uri, context),
        }
    }

    fn options(
        &self,
        ticket: Ticket,
        requester: &Requester,
        uri: Url,
        context: &Context,
    ) -> Decision {
        let is_about_the_server = matches!(uri.path(), "" | "/") && uri.query().is_none();
        let session = context.session.and_then(|key| self.sessions.get(&key));
        let is_known = session.is_some_and(|session| session.target(&canonical(&uri)).is_some());
        if is_about_the_server || is_known {
            return reply(Reply::ok(context.session).with(headers::PUBLIC, public()));
        }
        ask(
            Ask::Options {
                session: context.session,
            },
            ServerEvent::Options {
                request: ticket,
                from: requester.clone(),
                uri: RequestUri(uri),
            },
        )
    }

    /// The session a method cannot do without.
    fn existing(&self, context: &Context) -> Result<(SessionHandle, &Session), Reply> {
        let session = context.session;
        session
            .and_then(|key| Some((key, self.sessions.get(&key)?)))
            .ok_or_else(|| Reply::new(StatusCode::SessionNotFound))
    }

    fn setup(
        &mut self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        uri: Url,
        context: &Context,
        limits: &HeaderLimits,
    ) -> Decision {
        let offer = read!(request, limits, TransportOffer)?;
        let offer = mandatory(HeaderName::Transport, offer)?;
        let accept_ranges = read!(request, limits, AcceptRanges)?;
        let accept_ranges = mandatory(HeaderName::AcceptRanges, accept_ranges)?;
        let conditions = conditions(request, Purpose::Setup, limits)?;
        let key = canonical(&uri);
        let entry = context.session.and_then(|key| self.sessions.get(&key));
        let known = entry.and_then(|entry| Some((entry.state, entry.stream(&key)?.handle)));
        match (entry, known) {
            (Some(entry), None) => self.check_new_stream(entry, &key)?,
            (None, _) => self.check_new_session(ticket.connection)?,
            (Some(_), Some(_)) => {}
        }
        let (session, is_new_session) = match context.session {
            Some(session) => (session, false),
            None => (SessionHandle(self.next_session), true),
        };
        let (stream, is_new_stream) = match known {
            Some((_, stream)) => (stream, false),
            None => (StreamHandle(self.next_stream), true),
        };
        let offers = self.usable(ticket.connection, &offer, stream)?;
        self.next_session += 1;
        self.next_stream += 1;
        let event = ServerEvent::Setup {
            request: ticket,
            session,
            stream,
            from: requester.clone(),
            uri: RequestUri(uri.clone()),
            change: known.map(|(state, _)| state),
            offers: offers.clone(),
            accept_ranges: accept_ranges.clone(),
            conditions: conditions.clone(),
        };
        let setup = SetupAsk {
            session,
            is_new_session,
            stream,
            is_new_stream,
            uri,
            offers,
            accept_ranges,
            pipeline: context.pipeline,
            requester: requester.clone(),
            conditions,
        };
        ask(Ask::Setup(Box::new(setup)), event)
    }

    /// §13.3: a SETUP in a session joins its aggregate, or gets 459.
    fn check_new_stream(&self, session: &Session, uri: &Url) -> Result<(), Reply> {
        let count = session.streams.len();
        session
            .state
            .on_event(count, SessionEvent::SetupNew)
            .map_err(|refusal| Reply::refusal(refusal, &Method::Setup, session.state))?;
        if session.aggregate.as_ref() == Some(uri) || !session.can_aggregate() {
            return Err(Reply::new(StatusCode::AggregateOperationNotAllowed));
        }
        if count >= self.config.limits.engine.max_streams {
            return Err(Reply::new(StatusCode::ServiceUnavailable)
                .because("the session has too many streams"));
        }
        Ok(())
    }

    fn check_new_session(&self, connection: ConnectionId) -> Result<(), Reply> {
        let limits = &self.config.limits;
        let entry = self.connections.get(&connection);
        let own = entry.map_or(0, Connection::session_count);
        if self.sessions.len().saturating_add(self.reserved) >= limits.engine.max_sessions
            || own >= limits.max_sessions_per_connection
        {
            return Err(Reply::new(StatusCode::ServiceUnavailable).because("too many sessions"));
        }
        Ok(())
    }

    /// The specifications that may be used, made ready to be answered with.
    fn usable(
        &self,
        connection: ConnectionId,
        offer: &TransportOffer,
        stream: StreamHandle,
    ) -> Result<Vec<TransportSpec>, Reply> {
        let unsupported = || Reply::new(StatusCode::UnsupportedTransport);
        let entry = self.connections.get(&connection).ok_or_else(unsupported)?;
        let peer = Host::from(entry.peer.ip().to_canonical());
        // §18.54: 463 is a MUST as soon as an address is not allowed, whatever else is offered.
        if offer.understood().any(|spec| !is_allowed(spec, &peer)) {
            return Err(Reply::new(StatusCode::DestinationProhibited));
        }
        let has_mux = self.config.has(&FeatureTag::SetupRtpRtcpMux);
        let usable = offer.understood().filter_map(|spec| {
            if spec.rtcp_mux() && !has_mux {
                return None;
            }
            let answer = match spec.route() {
                Route::Interleaved(wanted) => {
                    let channels = entry.free_channels(*wanted, stream)?;
                    TransportSpec::interleaved(spec.profile(), channels)
                }
                Route::Udp { dest, .. } if spec.delivery() == Delivery::Unicast => {
                    let dest = dest.clone().map(|dest| dest.with_default_host(&peer));
                    TransportSpec::unicast(spec.profile(), dest)
                }
                Route::Udp { dest, .. } => {
                    let mut answer = TransportSpec::multicast(spec.profile(), dest.clone());
                    if let Some(ttl) = spec.ttl() {
                        answer = answer.with_ttl(ttl).ok()?;
                    }
                    if let Some(layers) = spec.layers() {
                        answer = answer.with_layers(layers).ok()?;
                    }
                    answer
                }
            };
            Some(if spec.rtcp_mux() {
                answer.with_rtcp_mux()
            } else {
                answer
            })
        });
        let usable: Vec<_> = usable.collect();
        if usable.is_empty() {
            return Err(unsupported());
        }
        Ok(usable)
    }

    fn play(
        &self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        uri: &Url,
        context: &Context,
        limits: &HeaderLimits,
    ) -> Decision {
        let (session, entry) = self.existing(context)?;
        let target = target(entry, uri)?;
        entry
            .state
            .on_event(entry.streams.len(), SessionEvent::Play(target))
            .map_err(|refusal| Reply::refusal(refusal, &Method::Play, entry.state))?;
        let range = read!(request, limits, TimeRange)?;
        let seek_style = read!(request, limits, SeekStyle)?;
        let scale = read!(request, limits, Scale)?;
        let speed = read!(request, limits, Speed)?;
        if range.as_ref().is_some_and(TimeRange::is_query) {
            return Err(Reply::bad_request("Range: neither a start nor an end"));
        }
        let format = range.as_ref().map(TimeRange::format);
        check_format(entry, format.as_ref())?;
        // §17.4.28: the channels went with their connection, and may come back with another.
        if entry
            .streams
            .iter()
            .any(super::session::Stream::is_detached)
        {
            return Err(Reply::new(StatusCode::DataTransportNotReadyYet));
        }
        let event = ServerEvent::Play {
            request: ticket,
            from: requester.clone(),
            session,
            state: entry.state,
            format: format.clone().unwrap_or_else(|| entry.default_format()),
            range,
            seek_style,
            scale,
            speed,
        };
        let play = Ask::Play {
            session,
            uri: uri.clone(),
            format,
            wants_scale: scale.is_some(),
            wants_speed: speed.is_some(),
        };
        ask(play, event)
    }

    fn pause(
        &self,
        ticket: Ticket,
        requester: &Requester,
        uri: &Url,
        context: &Context,
    ) -> Decision {
        let (session, entry) = self.existing(context)?;
        let target = target(entry, uri)?;
        entry
            .state
            .on_event(entry.streams.len(), SessionEvent::Pause(target))
            .map_err(|refusal| Reply::refusal(refusal, &Method::Pause, entry.state))?;
        ask(
            Ask::Pause { session },
            ServerEvent::Pause {
                request: ticket,
                from: requester.clone(),
                session,
                state: entry.state,
                format: entry.default_format(),
            },
        )
    }

    /// §13.7.1. A session that is gone is not named in the answer, and one that is there is.
    fn teardown(&mut self, uri: &Url, context: &Context, now: Instant) -> Decision {
        let (session, entry) = self.existing(context)?;
        let target = target(entry, uri)?;
        let next = entry
            .state
            .on_event(entry.streams.len(), SessionEvent::Teardown(target))
            .map_err(|refusal| Reply::refusal(refusal, &Method::Teardown, entry.state))?;
        if next.state() == SessionState::Init {
            self.end_session(session, SessionEnd::TornDown, now);
        } else {
            self.remove_stream(session, &canonical(uri));
        }
        reply(Reply::ok(Some(session)))
    }

    fn remove_stream(&mut self, session: SessionHandle, uri: &Url) {
        let Some(entry) = self.sessions.get_mut(&session) else {
            return;
        };
        let Some(at) = entry.streams.iter().position(|stream| stream.place == *uri) else {
            return;
        };
        let stream = entry.streams.remove(at);
        self.streams.remove(&stream.handle);
        self.free_channels(stream.carrier, stream.handle);
        self.events.push_back(ServerEvent::StreamRemoved {
            session,
            stream: stream.handle,
        });
    }

    /// The parameters in the body (§13.8, §13.9), none for no body. A 400 has no body here, because the
    /// answer to a SET_PARAMETER may name parameters that are wrong and nothing else (§13.9).
    fn parameters(&self, request: &Received) -> Result<TextParameters, Reply> {
        const IDENTITY: &str = "identity";
        if request.body.is_empty() {
            return Ok(TextParameters::default());
        }
        let is_known = request
            .head
            .values(headers::CONTENT_TYPE.as_str())
            .all(is_text_parameters);
        let has_type = request.head.values(headers::CONTENT_TYPE.as_str()).count() > 0;
        // §18.15: a coding that is not acceptable is 415 too.
        let is_plain = request
            .head
            .values(headers::CONTENT_ENCODING.as_str())
            .all(|coding| coding.eq_ignore_ascii_case(IDENTITY));
        if !(is_known && has_type && is_plain) {
            return Err(Reply::new(StatusCode::UnsupportedMediaType));
        }
        let limits = &self.config.limits.parameters;
        let parsed = TextParameters::parse(&request.body, limits, Reading::Strict);
        let parsed = parsed.map_err(|error| {
            Reply::new(match error {
                ParameterError::Limit(_) => StatusCode::RequestMessageBodyTooLarge,
                ParameterError::Line { .. } => StatusCode::BadRequest,
            })
        })?;
        Ok(parsed.into_parts().0)
    }

    fn set_parameter(
        &self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        uri: Url,
        context: &Context,
    ) -> Decision {
        let parameters = self.parameters(request)?;
        if parameters.is_empty() {
            return reply(Reply::ok(context.session));
        }
        ask(
            Ask::SetParameters {
                session: context.session,
                names: names(&parameters),
            },
            ServerEvent::SetParameter {
                request: ticket,
                from: requester.clone(),
                session: context.session,
                uri: RequestUri(uri),
                parameters,
            },
        )
    }

    fn get_parameter(
        &self,
        ticket: Ticket,
        request: &Received,
        requester: &Requester,
        uri: Url,
        context: &Context,
        limits: &HeaderLimits,
    ) -> Decision {
        const QUERIES: [HeaderName; 4] = [
            HeaderName::AcceptRanges,
            HeaderName::MediaRange,
            HeaderName::MediaProperties,
            HeaderName::RtpInfo,
        ];
        let is_asked = |header: &HeaderName| request.head.values(header.name()).next().is_some();
        let names = names(&self.parameters(request)?);
        let mut queries: Vec<_> = QUERIES.into_iter().filter(is_asked).collect();
        let range = read!(request, limits, TimeRange)?;
        // §18.45: RTP-Info goes with a Range.
        if range.is_some() || queries.contains(&HeaderName::RtpInfo) {
            queries.push(HeaderName::Range);
        }
        if queries.is_empty() && names.is_empty() {
            return reply(Reply::ok(context.session));
        }
        let conditions = conditions(request, Purpose::Query, limits)?;
        let format = range.as_ref().map(TimeRange::format);
        let entry = context.session.and_then(|key| self.sessions.get(&key));
        if let Some(entry) = entry {
            check_format(entry, format.as_ref())?;
        }
        ask(
            Ask::Parameters {
                session: context.session,
                uri: uri.clone(),
                queries: queries.clone(),
                format: format.clone(),
                names: names.clone(),
                conditions: conditions.clone(),
            },
            ServerEvent::GetParameter {
                request: ticket,
                from: requester.clone(),
                session: context.session,
                uri: RequestUri(uri),
                queries,
                format: format.or_else(|| Some(entry?.default_format())),
                parameters: names,
                conditions,
            },
        )
    }
}

fn names(parameters: &TextParameters) -> Vec<ParameterName> {
    let entries = parameters.entries().iter();
    entries.map(|entry| entry.name().clone()).collect()
}

fn accept(request: &Received) -> Option<String> {
    let lines = request.head.values("Accept");
    let lines: Vec<_> = lines.filter_map(scan::unfold).collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

fn target(session: &Session, uri: &Url) -> Result<Target, Reply> {
    session
        .target(&canonical(uri))
        .ok_or_else(|| Reply::new(StatusCode::NotFound).because("not a URI of the session"))
}

/// The format of the `Range` in a PLAY, if it has one that the media knows too.
pub(super) fn asked_format(
    session: &Session,
    request: &Received,
    limits: &HeaderLimits,
) -> Option<RangeFormat> {
    let range = read!(request, limits, TimeRange).ok()??;
    Some(range.format()).filter(|format| session.media_formats.formats().contains(format))
}

/// §18.40: a time format that the media does not have is 456, with the ones it has.
fn check_format(session: &Session, format: Option<&RangeFormat>) -> Result<(), Reply> {
    let formats = &session.media_formats;
    if format.is_none_or(|format| formats.formats().contains(format)) {
        return Ok(());
    }
    Err(Reply::new(StatusCode::HeaderFieldNotValidForResource)
        .with(headers::ACCEPT_RANGES, formats))
}

fn hosts(addresses: &AddressPair) -> impl Iterator<Item = &Host> {
    let addresses = core::iter::once(addresses.rtp()).chain(addresses.rtcp());
    addresses.filter_map(|address| address.host())
}

/// Whether `host` is a multicast group. A name is not taken for one.
fn is_group(host: &Host) -> bool {
    match host {
        Host::V4(address) => address.is_multicast(),
        Host::V6(address) => address.is_multicast(),
        Host::Name(_) => false,
    }
}

/// Whether each address names a group. One that has only a port names nobody.
pub(super) fn is_to_groups(addresses: &AddressPair) -> bool {
    let mut addresses = core::iter::once(addresses.rtp()).chain(addresses.rtcp());
    addresses.all(|address| address.host().is_some_and(is_group))
}

pub(super) fn is_peer(host: &Host, peer: &Host) -> bool {
    match host {
        Host::V6(address) => Host::from(address.to_canonical()) == *peer,
        _ => host == peer,
    }
}

/// §21.2.1: media goes to the client itself, or to a group.
fn is_allowed(spec: &TransportSpec, peer: &Host) -> bool {
    let Route::Udp {
        dest: Some(dest), ..
    } = spec.route()
    else {
        return true;
    };
    match spec.delivery() {
        Delivery::Unicast => hosts(dest).all(|host| is_peer(host, peer)),
        Delivery::Multicast => is_to_groups(dest),
    }
}
