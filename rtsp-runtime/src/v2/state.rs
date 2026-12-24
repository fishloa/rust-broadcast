//! The session state machine (RFC 7826 App. B) as one function of the state, the number of media
//! streams and what happens. The client reads it to predict what the server will answer.

use crate::StatusCode;

/// The state of one session (RFC 7826 App. B.1).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    /// No session exists.
    Init,
    /// The session exists and no media is delivered.
    Ready,
    /// The session is playing. It stays so when the media ends, until a PAUSE.
    Play,
}

impl SessionState {
    /// The name RFC 7826 gives the state.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Init => "Init",
            Self::Ready => "Ready",
            Self::Play => "Play",
        }
    }
}

broadcast_core::impl_spec_display!(SessionState);

/// What a request URI stands for. With one stream in the session both work alike (App. B.4).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// The whole presentation, by the aggregate control URI.
    Aggregate,
    /// One media stream of the session.
    Stream,
}

impl Target {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Aggregate => "aggregate",
            Self::Stream => "stream",
        }
    }
}

broadcast_core::impl_spec_display!(Target);

/// An event of the tables of RFC 7826 App. B.4.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionEvent {
    /// DESCRIBE, OPTIONS, SET_PARAMETER or GET_PARAMETER (Table 9).
    Parameters,
    /// SETUP of a URI that is not in the session.
    SetupNew,
    /// SETUP of a stream of the session, to change its transport.
    SetupAgain,
    /// The same, at a server that allows it while playing.
    SetupAgainAllowed,
    /// PLAY.
    Play(Target),
    /// PAUSE.
    Pause(Target),
    /// TEARDOWN by the client.
    Teardown(Target),
    /// The server sent PLAY_NOTIFY.
    PlayNotify,
    /// All media, or the requested range, has been delivered.
    EndOfMedia,
    /// A request was answered with a redirection, or the server sent REDIRECT without a time.
    Redirected,
    /// The server sent REDIRECT with the time it takes effect.
    RedirectScheduled,
    /// The time of a scheduled redirect was reached.
    RedirectReached,
    /// The client showed no sign of life for the session timeout.
    Timeout,
}

impl SessionEvent {
    /// A short label for the event.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Parameters => "parameters",
            Self::SetupNew => "SETUP of a new stream",
            Self::SetupAgain => "SETUP of a known stream",
            Self::SetupAgainAllowed => "SETUP of a known stream, allowed in Play",
            Self::Play(_) => "PLAY",
            Self::Pause(_) => "PAUSE",
            Self::Teardown(_) => "TEARDOWN",
            Self::PlayNotify => "PLAY_NOTIFY",
            Self::EndOfMedia => "end of media",
            Self::Redirected => "redirect",
            Self::RedirectScheduled => "scheduled redirect",
            Self::RedirectReached => "redirect point reached",
            Self::Timeout => "timeout",
        }
    }
}

broadcast_core::impl_spec_display!(SessionEvent);

/// Where an allowed event leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Transition {
    state: SessionState,
    streams: usize,
}

impl Transition {
    const ENDED: Self = Self {
        state: SessionState::Init,
        streams: 0,
    };

    /// The state after the event.
    #[must_use]
    pub const fn state(self) -> SessionState {
        self.state
    }

    /// The number of media streams after the event.
    #[must_use]
    pub const fn streams(self) -> usize {
        self.streams
    }
}

/// Why an event is not allowed. The state stays as it was.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// There is no session.
    SessionNotFound,
    /// The method is not valid in this state.
    NotValidInState,
    /// The URI is one stream of several, and the method needs the aggregate.
    AggregateOnly,
}

impl Refusal {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SessionNotFound => "session not found",
            Self::NotValidInState => "method not valid in this state",
            Self::AggregateOnly => "only aggregate operation allowed",
        }
    }

    /// The status a server answers with (RFC 7826 §17.4.18, §17.4.19, §17.4.24).
    #[must_use]
    pub const fn status(self) -> StatusCode {
        match self {
            Self::SessionNotFound => StatusCode::SessionNotFound,
            Self::NotValidInState => StatusCode::MethodNotValidInThisState,
            Self::AggregateOnly => StatusCode::OnlyAggregateOperationAllowed,
        }
    }
}

broadcast_core::impl_spec_display!(Refusal);

impl SessionState {
    /// What `event` does to a session in this state with `streams` media streams.
    ///
    /// # Errors
    /// The [`Refusal`] when the tables do not allow it.
    pub const fn on_event(
        self,
        streams: usize,
        event: SessionEvent,
    ) -> Result<Transition, Refusal> {
        const fn to(state: SessionState, streams: usize) -> Result<Transition, Refusal> {
            Ok(Transition { state, streams })
        }
        let aggregated = streams > 1;
        match event {
            SessionEvent::Parameters
            | SessionEvent::EndOfMedia
            | SessionEvent::RedirectScheduled => to(self, streams),
            SessionEvent::Redirected | SessionEvent::RedirectReached | SessionEvent::Timeout => {
                Ok(Transition::ENDED)
            }
            SessionEvent::SetupNew => match self {
                Self::Init => to(Self::Ready, 1),
                Self::Ready => to(Self::Ready, streams.saturating_add(1)),
                Self::Play => Err(Refusal::NotValidInState),
            },
            SessionEvent::SetupAgain => match self {
                Self::Init => Err(Refusal::SessionNotFound),
                Self::Ready => to(Self::Ready, streams),
                Self::Play => Err(Refusal::NotValidInState),
            },
            SessionEvent::SetupAgainAllowed => match self {
                Self::Init => Err(Refusal::SessionNotFound),
                Self::Ready | Self::Play => to(self, streams),
            },
            SessionEvent::Play(target) | SessionEvent::Pause(target) => match (self, target) {
                (Self::Init, _) => Err(Refusal::SessionNotFound),
                (_, Target::Stream) if aggregated => Err(Refusal::AggregateOnly),
                _ if matches!(event, SessionEvent::Play(_)) => to(Self::Play, streams),
                _ => to(Self::Ready, streams),
            },
            SessionEvent::Teardown(target) => match (self, target) {
                (Self::Init, _) => Err(Refusal::SessionNotFound),
                (Self::Ready, Target::Stream) if aggregated => to(Self::Ready, streams - 1),
                (Self::Play, Target::Stream) if aggregated => Err(Refusal::NotValidInState),
                _ => Ok(Transition::ENDED),
            },
            SessionEvent::PlayNotify => match self {
                Self::Init => Err(Refusal::SessionNotFound),
                Self::Ready => Err(Refusal::NotValidInState),
                Self::Play => to(Self::Play, streams),
            },
        }
    }
}
