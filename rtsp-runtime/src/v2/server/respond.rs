//! The host's answers: whether one fits its request, and what it changes.

use std::collections::BTreeMap;

use broadcast_core::stage::Instant;
use rtsp_types::headers;
use url::Url;

use super::answer::{
    AnswerError, MediaExtent, ParameterAnswer, PauseAnswer, PlayAnswer, Position, ServerAnswer,
    SetupAnswer, have_common,
};
use super::connection::{Ask, SetupAsk};
use super::decide::{is_peer, is_to_groups};
use super::event::{ServerError, ServerEvent, SessionHandle, Ticket};
use super::reply::{Reply, allowed, public};
use super::session::{Played, Session, Stream, canonical};
use super::{ConnectionId, Server};
use crate::StatusCode;
use crate::v2::{
    AcceptRanges, CSeq, Delivery, FeatureTag, HeaderName, Host, MediaProperties, RangeFormat,
    Route, RtpInfo, Scale, Security, SessionEnd, SessionEvent, SessionState, Target, TimeRange,
    TransportSpec,
};

const NO_SUCH_STREAM: &str = "it names a stream that the session does not have";

/// What an answer does once it is known to fit.
enum Effect {
    None,
    Setup(Box<SetupAnswer>),
    Play(SessionHandle, PlayFacts),
    Pause(SessionHandle),
    Redirect(SessionHandle),
    /// The SETUP does not take place, whatever the host has prepared.
    Unmet,
}

/// What an answer to a PLAY says that holds from then on.
struct PlayFacts {
    properties: Option<MediaProperties>,
    /// The format of its `Range`.
    format: RangeFormat,
    scale: Scale,
}

fn sorted(allow: &str) -> Vec<&str> {
    let mut names: Vec<_> = allow.split(", ").collect();
    names.sort_unstable();
    names
}

fn check_extent(
    session: &Session,
    properties: Option<&MediaProperties>,
    extent: &MediaExtent,
) -> Result<(), AnswerError> {
    let properties = properties.unwrap_or(&session.properties);
    let is_missing = properties.is_time_progressing() && *extent == MediaExtent::Unchanged;
    if is_missing || !extent.covers(&session.media_formats) {
        return Err(AnswerError::Missing(HeaderName::MediaRange));
    }
    Ok(())
}

/// The `Range` of an answer is in the format of the request, or else in one the client can read.
fn check_range(
    session: Option<&Session>,
    range: &TimeRange,
    asked: Option<&RangeFormat>,
) -> Result<(), AnswerError> {
    let format = range.format();
    let fits = match asked {
        Some(asked) => *asked == format,
        None => session.is_none_or(|session| session.is_readable(&format)),
    };
    if fits {
        return Ok(());
    }
    Err(AnswerError::RangeFormat)
}

/// What GET_PARAMETER is told about the packets (§18.45): the values are for a session that plays.
fn check_rtp_info(
    session: Option<&Session>,
    rtp_info: Option<&RtpInfo>,
    request_uri: &Url,
) -> Result<(), AnswerError> {
    let (Some(session), Some(rtp_info)) = (session, rtp_info) else {
        return Ok(());
    };
    if session.state != SessionState::Play && !rtp_info.is_query() {
        return Err(AnswerError::RtpInfo("the session does not play"));
    }
    if !session.has_all_in(rtp_info, request_uri) {
        return Err(AnswerError::RtpInfo(NO_SUCH_STREAM));
    }
    Ok(())
}

/// The position that goes with an error may be in the format of the request or in any the client can
/// read: it is not an answer to the `Range`.
fn check_position(
    session: Option<&Session>,
    position: &Position,
    asked: Option<&RangeFormat>,
) -> Result<(), AnswerError> {
    check_range(session, &position.range, asked)
        .or_else(|_| check_range(session, &position.range, None))
}

impl Server {
    /// Answers a request. The answer is written at once, or never: a request is given to the host only
    /// when every earlier one of its connection has been answered.
    ///
    /// # Errors
    /// [`ServerError::UnknownRequest`] when the request was cancelled in the meantime.
    /// [`ServerError::Answer`] for an answer that does not fit, and [`ServerError::Engine`] when there
    /// is no random identifier for a new session: the request still waits for another answer.
    pub fn respond(
        &mut self,
        request: Ticket,
        answer: impl Into<ServerAnswer>,
        now: Instant,
    ) -> Result<(), ServerError> {
        let connection = self.connections.get(&request.connection);
        let ask = connection.and_then(|entry| entry.ask(request.number));
        let ask = ask.ok_or(ServerError::UnknownRequest(request))?;
        let (reply, effect) = self.check(request.connection, ask, answer.into())?;
        let token = match (&effect, ask) {
            (Effect::Setup(_), ask) if ask.makes_session() => Some(self.new_token()?),
            _ => None,
        };
        let entry = self.connections.get_mut(&request.connection);
        let Some(waiting) = entry.and_then(|entry| entry.pop()) else {
            return Err(ServerError::UnknownRequest(request));
        };
        let super::connection::Work::AtHost(ask) = &waiting.work else {
            return Err(ServerError::UnknownRequest(request));
        };
        self.reserved -= usize::from(ask.makes_session());
        if let Some(session) = ask.session() {
            self.release(session, now);
        }
        match (effect, ask) {
            (Effect::Setup(answer), Ask::Setup(ask)) => {
                self.set_up(request.connection, ask, *answer, token, now);
            }
            (Effect::Play(session, facts), Ask::Play { format, .. }) => {
                self.play_on(session, facts, format.as_ref(), waiting.echo.cseq);
                self.count_time(session, now);
            }
            (Effect::Pause(session), _) => {
                if let Some(session) = self.sessions.get_mut(&session) {
                    session.apply(SessionEvent::Pause(Target::Aggregate));
                }
                self.count_time(session, now);
            }
            (Effect::Redirect(session), _) => {
                self.end_session(session, SessionEnd::Redirected, now);
            }
            (Effect::Unmet, _) => self.events.push_back(ServerEvent::Cancelled(request)),
            _ => {}
        }
        let closes = waiting.closes;
        self.answer(request.connection, &waiting.echo, closes, reply, now);
        self.note_admitted(request.connection, now);
        self.ready.push_back(request.connection);
        self.run_ready(now);
        Ok(())
    }

    fn check(
        &self,
        connection: ConnectionId,
        ask: &Ask,
        answer: ServerAnswer,
    ) -> Result<(Reply, Effect), AnswerError> {
        let session = match ask {
            Ask::Setup(ask) => Some(ask.session),
            _ => ask.session(),
        };
        let ok = || Reply::ok(session);
        match (ask, answer) {
            (
                Ask::Position {
                    refusal, format, ..
                },
                ServerAnswer::Position(position),
            ) => {
                let session = session.and_then(|key| self.sessions.get(&key));
                check_position(session, &position, format.as_ref())?;
                let reply = Reply {
                    status: refusal.status,
                    session: refusal.session,
                    tells_timeout: false,
                    fields: refusal.fields.clone(),
                    body: refusal.body.clone(),
                    last_modified: None,
                };
                Ok((reply.with_all(position.headers()), Effect::None))
            }
            (Ask::Position { .. }, _) => Err(AnswerError::WrongKind),
            (_, ServerAnswer::Redirect(answer)) => {
                let reply = Reply::new(answer.kind.status()).with_all(answer.headers());
                let effect = ask.session().map_or(Effect::None, Effect::Redirect);
                Ok((reply, effect))
            }
            (Ask::Play { format, .. }, ServerAnswer::PlayError(answer)) => {
                let session = session.and_then(|key| self.sessions.get(&key));
                check_position(session, &answer.position, format.as_ref())?;
                let mut error = answer.error;
                error.check_parameters(&[])?;
                error
                    .fields
                    .retain(|(name, _)| *name != headers::MEDIA_RANGE);
                let reply = self.error(ask, error);
                Ok((reply.with_all(answer.position.headers()), Effect::None))
            }
            (Ask::Play { .. }, ServerAnswer::Error(_)) => Err(AnswerError::WrongKind),
            (_, ServerAnswer::Error(error)) => {
                error.check_parameters(ask.parameters())?;
                Ok((self.error(ask, error), Effect::None))
            }
            (Ask::Options { .. }, ServerAnswer::Options(answer)) => {
                let public = public();
                // §13.1: `Allow` is there unless it says the same.
                let allow = answer.allow.filter(|a| sorted(a) != sorted(&public));
                let allow = allow.map(|allow| (headers::ALLOW, allow));
                let reply = ok().with(headers::PUBLIC, public);
                Ok((reply.with_all(allow.into_iter().collect()), Effect::None))
            }
            (Ask::Describe(conditions), ServerAnswer::Describe(answer)) => {
                if let Some(status) = conditions.unmet(&answer.validators) {
                    let reply = Reply::new(status).about(answer.validators);
                    return Ok((reply, Effect::None));
                }
                let mut reply = ok().with_all(answer.headers()).about(answer.validators);
                reply.body = Some(answer.body);
                Ok((reply, Effect::None))
            }
            (Ask::Setup(ask), ServerAnswer::Setup(answer)) => {
                self.check_setup(connection, ask, &answer)?;
                let version = answer.validators.clone();
                if let Some(status) = ask.conditions.unmet(&version) {
                    let known = (!ask.is_new_session).then_some(ask.session);
                    let reply = Reply::new(status).in_session(known).about(version);
                    return Ok((reply, Effect::Unmet));
                }
                let mut reply = ok().with_all(answer.headers()).about(version);
                reply.tells_timeout = true;
                Ok((reply, Effect::Setup(answer)))
            }
            (Ask::Play { session, .. }, ServerAnswer::Play(answer)) => {
                self.check_play(ask, &answer)?;
                let reply = ok().with_all(answer.headers());
                let facts = PlayFacts {
                    properties: answer.properties,
                    format: answer.range.format(),
                    scale: answer.scale.unwrap_or(Scale::NORMAL),
                };
                Ok((reply, Effect::Play(*session, facts)))
            }
            (Ask::Pause { session }, ServerAnswer::Pause(answer)) => {
                self.check_pause(*session, &answer)?;
                let reply = ok().with_all(answer.headers());
                Ok((reply, Effect::Pause(*session)))
            }
            (
                Ask::Parameters {
                    session,
                    uri,
                    queries,
                    format,
                    names,
                    conditions,
                },
                ServerAnswer::Parameters(answer),
            ) => {
                let entry = session.and_then(|key| self.sessions.get(&key));
                self::check_parameters(entry, queries, format.as_ref(), &answer)?;
                check_rtp_info(entry, answer.rtp_info.as_ref(), uri)?;
                answer.check_parameters(names)?;
                if let Some(status) = conditions.unmet(&answer.validators) {
                    let reply = Reply::new(status).in_session(*session);
                    return Ok((reply.about(answer.validators), Effect::None));
                }
                let mut reply = ok().with_all(answer.headers());
                reply = reply.about(answer.validators.clone());
                let body = Some(&answer.parameters).filter(|told| !told.is_empty());
                reply.body = body.map(Into::into);
                Ok((reply, Effect::None))
            }
            (Ask::SetParameters { .. }, ServerAnswer::ParametersSet(_)) => Ok((ok(), Effect::None)),
            _ => Err(AnswerError::WrongKind),
        }
    }

    fn error(&self, ask: &Ask, error: super::ErrorAnswer) -> Reply {
        let session = ask.session();
        let mut reply = Reply::new(error.status).in_session(session);
        if error.status == StatusCode::MethodNotValidInThisState {
            let state = session.and_then(|session| self.state(session));
            let state = state.unwrap_or(SessionState::Init);
            reply = reply.with(headers::ALLOW, allowed(&ask.method(), state));
        }
        reply.body = error.body;
        reply.with_all(error.fields)
    }

    fn check_setup(
        &self,
        connection: ConnectionId,
        ask: &SetupAsk,
        answer: &SetupAnswer,
    ) -> Result<(), AnswerError> {
        let peer = self.connections.get(&connection);
        let peer = peer.map(|entry| Host::from(entry.peer.ip().to_canonical()));
        check_transport(&answer.transport, &ask.offers, peer.as_ref())?;
        if !have_common(&answer.accept_ranges, &ask.accept_ranges) {
            return Err(AnswerError::NoCommonFormat);
        }
        let aggregate = answer.aggregate.as_deref().map(canonical);
        let Some(session) = self.sessions.get(&ask.session) else {
            return Ok(());
        };
        if aggregate.is_some() && aggregate != session.aggregate {
            return Err(AnswerError::Aggregate);
        }
        if session.state != SessionState::Play {
            return Ok(());
        }
        let Some((range, rtp_info)) = &answer.change_point else {
            return Err(AnswerError::Missing(HeaderName::Range));
        };
        if !session.has_all_in(rtp_info, &ask.uri) {
            return Err(AnswerError::RtpInfo(NO_SUCH_STREAM));
        }
        // The formats of this SETUP hold from now on.
        let format = range.format();
        let has = |formats: &AcceptRanges| formats.formats().contains(&format);
        let is_read = has(&ask.accept_ranges) || session.play_format.as_ref() == Some(&format);
        if is_read && has(&answer.accept_ranges) {
            return Ok(());
        }
        Err(AnswerError::RangeFormat)
    }

    fn check_play(&self, ask: &Ask, answer: &PlayAnswer) -> Result<(), AnswerError> {
        let Ask::Play {
            session,
            uri,
            format,
            wants_scale,
            wants_speed,
        } = ask
        else {
            return Err(AnswerError::WrongKind);
        };
        let session = self.sessions.get(session);
        check_range(session, &answer.range, format.as_ref())?;
        if let Some(session) = session {
            check_extent(session, answer.properties.as_ref(), &answer.extent)?;
            let rtp_info = answer.rtp_info.as_ref();
            if rtp_info.is_some_and(|rtp_info| !session.has_all_in(rtp_info, uri)) {
                return Err(AnswerError::RtpInfo(NO_SUCH_STREAM));
            }
        }
        let must_tell = [
            (
                *wants_scale,
                FeatureTag::PlayScale,
                answer.scale.is_some(),
                HeaderName::Scale,
            ),
            (
                *wants_speed,
                FeatureTag::PlaySpeed,
                answer.speed.is_some(),
                HeaderName::Speed,
            ),
        ];
        for (is_wanted, feature, is_told, header) in must_tell {
            if is_wanted && !is_told && self.config.has(&feature) {
                return Err(AnswerError::Missing(header));
            }
        }
        Ok(())
    }

    fn check_pause(&self, session: SessionHandle, answer: &PauseAnswer) -> Result<(), AnswerError> {
        let session = self.sessions.get(&session);
        check_range(session, &answer.range, None)?;
        session.map_or(Ok(()), |session| {
            check_extent(session, None, &answer.extent)
        })
    }

    fn set_up(
        &mut self,
        connection: ConnectionId,
        ask: &SetupAsk,
        answer: SetupAnswer,
        token: Option<super::SessionToken>,
        now: Instant,
    ) {
        if let Some(token) = token {
            let security = self.connections.get(&connection);
            let security = security.map_or(Security::Plain, |entry| entry.security);
            self.tokens.insert(token.clone(), ask.session);
            let session = Session {
                token,
                state: SessionState::Init,
                streams: Vec::new(),
                aggregate: answer.aggregate.as_deref().map(canonical),
                owner: ask.requester.clone(),
                security,
                made_on: connection,
                control: answer.aggregate.as_deref().cloned(),
                heard_at: now,
                due: None,
                connection: Some(connection),
                client_formats: ask.accept_ranges.clone(),
                media_formats: answer.accept_ranges.clone(),
                properties: answer.properties.clone(),
                play_format: None,
                played: None,
                has_sent: false,
                pipeline: ask.pipeline.map(|number| (connection, number)),
                busy: None,
                turn: None,
                waiters: BTreeMap::new(),
            };
            self.sessions.insert(ask.session, session);
            if let Some(entry) = self.connections.get_mut(&connection) {
                entry.sessions.insert(ask.session);
                entry.made.insert(ask.session);
                if let Some(number) = ask.pipeline {
                    let binding = (ask.requester.user.clone(), number);
                    entry.pipelines.insert(binding, ask.session);
                }
            }
        }
        let Some(session) = self.sessions.get_mut(&ask.session) else {
            return;
        };
        let event = if ask.is_new_stream {
            SessionEvent::SetupNew
        } else {
            SessionEvent::SetupAgainAllowed
        };
        session.apply(event);
        session.client_formats = ask.accept_ranges.clone();
        session.media_formats = answer.accept_ranges;
        session.properties = answer.properties;
        let channels = match answer.transport.route() {
            Route::Interleaved(channels) => Some(*channels),
            Route::Udp { .. } => None,
        };
        let stream = Stream {
            handle: ask.stream,
            uri: ask.uri.clone(),
            place: canonical(&ask.uri),
            transport: answer.transport,
            carrier: channels.map(|_| connection),
        };
        let mut streams = session.streams.iter_mut();
        let before = match streams.find(|entry| entry.handle == ask.stream) {
            Some(entry) => core::mem::replace(entry, stream).carrier,
            None => {
                session.streams.push(stream);
                None
            }
        };
        self.streams.insert(ask.stream, ask.session);
        self.free_channels(before, ask.stream);
        if let (Some(channels), Some(entry)) = (channels, self.connections.get_mut(&connection)) {
            for channel in core::iter::once(channels.rtp()).chain(channels.rtcp()) {
                entry.channels.insert(channel, ask.stream);
            }
        }
        self.count_time(ask.session, now);
    }

    /// `asked` is the format of the `Range` in the PLAY with the number `cseq`.
    fn play_on(
        &mut self,
        session: SessionHandle,
        facts: PlayFacts,
        asked: Option<&RangeFormat>,
        cseq: Option<CSeq>,
    ) {
        let Some(session) = self.sessions.get_mut(&session) else {
            return;
        };
        session.apply(SessionEvent::Play(Target::Aggregate));
        session.properties = facts
            .properties
            .unwrap_or_else(|| session.properties.clone());
        session.play_format = asked.cloned().or_else(|| session.play_format.take());
        session.played = cseq.map(|cseq| Played {
            cseq,
            format: facts.format,
            scale: facts.scale,
        });
    }
}

fn check_parameters(
    session: Option<&Session>,
    queries: &[HeaderName],
    format: Option<&RangeFormat>,
    answer: &ParameterAnswer,
) -> Result<(), AnswerError> {
    answer.check(queries)?;
    match &answer.range {
        Some(range) => check_range(session, range, format),
        None => Ok(()),
    }
}

/// Whether `answer` is one of `offers`, with what only the server knows added to it.
fn check_transport(
    answer: &TransportSpec,
    offers: &[TransportSpec],
    peer: Option<&Host>,
) -> Result<(), AnswerError> {
    let same_kind = |offer: &&TransportSpec| {
        offer.profile() == answer.profile()
            && offer.delivery() == answer.delivery()
            && offer.rtcp_mux() == answer.rtcp_mux()
    };
    let mut offers = offers.iter().filter(same_kind);
    let (dest, src) = match answer.route() {
        Route::Interleaved(_) => {
            let is_offered = offers.any(|offer| offer.route() == answer.route());
            return if is_offered {
                Ok(())
            } else {
                Err(AnswerError::Transport("no such channels"))
            };
        }
        Route::Udp { dest, src } => (dest, src),
    };
    let Some(dest) = dest else {
        return Err(AnswerError::Transport("dest_addr is missing"));
    };
    let mut hosts = core::iter::once(dest.rtp()).chain(dest.rtcp());
    if answer.delivery() == Delivery::Multicast {
        let is_offered = offers.any(|offer| matches!(offer.route(), Route::Udp { .. }));
        return if is_offered && is_to_groups(dest) {
            Ok(())
        } else {
            Err(AnswerError::Transport("not a multicast group"))
        };
    }
    let goes_to_peer = hosts.all(|address| {
        let host = address.host();
        host.zip(peer)
            .is_some_and(|(host, peer)| is_peer(host, peer))
    });
    if !goes_to_peer {
        return Err(AnswerError::Transport("dest_addr is not the client"));
    }
    let is_offered = offers.any(|offer| match offer.route() {
        Route::Udp { dest: offered, .. } => offered.as_ref().is_none_or(|offered| offered == dest),
        Route::Interleaved(_) => false,
    });
    if !is_offered {
        return Err(AnswerError::Transport("dest_addr is another"));
    }
    if src.is_none() {
        return Err(AnswerError::Transport("src_addr is missing"));
    }
    Ok(())
}
