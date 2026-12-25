//! The `Session` header (RFC 7826 §18.49, §4.3).

use core::fmt;
use core::time::Duration;

use super::reader::{HeaderFault, Reader, header_value};
use super::value::DeltaSeconds;
use crate::lex::scan;
use crate::lex::{PARAM_SEP, VALUE_SEP};

/// The session timeout when the server names none (RFC 7826 §18.49).
pub const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(60);

const TIMEOUT: &str = "timeout";
/// `session-id = 1*256(ALPHA / DIGIT / safe)` (RFC 7826 §20.2.1). §4.3 asks for 8 to 128, which a
/// receiver does not enforce: the server that chose the id is the only judge of it.
const SESSION_ID_MAX_CHARS: usize = 256;
/// RFC 7826 §4.3 recommends 128 bits.
const RANDOM_ID_BYTES: usize = 16;

/// A session identifier (RFC 7826 §4.3): 1 to 256 letters, digits and `$-_.+`. Whoever knows it controls
/// the session (§21.1), so `Debug` prints only its length.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SessionToken(String);

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SessionToken({} characters)", self.0.len())
    }
}

impl SessionToken {
    /// A new identifier with 128 bits from the operating system's random source, as 32 hex digits.
    ///
    /// # Errors
    /// [`Error::RandomSource`](crate::Error::RandomSource) when that source fails.
    pub fn random() -> crate::Result<Self> {
        Self::from_source(|bytes| getrandom::fill(bytes).map_err(|_| crate::Error::RandomSource))
    }

    /// An identifier with 128 bits that `fill` writes.
    pub(super) fn from_source(
        fill: impl FnOnce(&mut [u8]) -> crate::Result<()>,
    ) -> crate::Result<Self> {
        let mut bytes = [0; RANDOM_ID_BYTES];
        fill(&mut bytes)?;
        Ok(Self(bytes.iter().map(|b| format!("{b:02x}")).collect()))
    }

    /// The identifier as written on the wire. It is case-sensitive.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for SessionToken {
    type Error = HeaderFault;

    fn try_from(text: &str) -> Result<Self, HeaderFault> {
        if text.is_empty() {
            return Err(HeaderFault::Missing("session-id"));
        }
        if text.len() > SESSION_ID_MAX_CHARS || !scan::is_session_text(text) {
            return Err(HeaderFault::Syntax("session-id"));
        }
        Ok(Self(text.to_owned()))
    }
}

impl fmt::Display for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The `Session` header (RFC 7826 §18.49).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Session {
    id: SessionToken,
    timeout: Option<DeltaSeconds>,
}

impl Session {
    /// A header with only the identifier.
    #[must_use]
    pub const fn new(id: SessionToken) -> Self {
        Self { id, timeout: None }
    }

    /// The same header with a session timeout.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for zero, which would end the session at once.
    pub fn with_timeout(self, timeout: DeltaSeconds) -> Result<Self, HeaderFault> {
        if timeout.get() == 0 {
            return Err(HeaderFault::OutOfRange(TIMEOUT));
        }
        Ok(Self {
            timeout: Some(timeout),
            ..self
        })
    }

    /// The session identifier.
    #[must_use]
    pub const fn id(&self) -> &SessionToken {
        &self.id
    }

    /// The timeout as written, if it was.
    #[must_use]
    pub const fn declared_timeout(&self) -> Option<DeltaSeconds> {
        self.timeout
    }

    /// The timeout in force: the declared one, else [`DEFAULT_SESSION_TIMEOUT`].
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
            .map_or(DEFAULT_SESSION_TIMEOUT, DeltaSeconds::as_duration)
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let (id, parameters) = match scan::halves(text, PARAM_SEP) {
            Some((id, parameters)) => (id.trim_end(), Some(parameters)),
            None => (text, None),
        };
        let mut session = Self::new(SessionToken::try_from(id)?);
        let Some(parameters) = parameters else {
            return Ok(session);
        };
        for parameter in cx.parameters(parameters, PARAM_SEP)? {
            match session.read_timeout(parameter) {
                Ok(timeout) => session.timeout = Some(timeout),
                Err(fault @ HeaderFault::OutOfRange(_)) => cx.set_aside(fault)?,
                Err(fault) => cx.leave_out(fault)?,
            }
        }
        Ok(session)
    }

    fn read_timeout(&self, parameter: &str) -> Result<DeltaSeconds, HeaderFault> {
        let (name, value) = scan::name_value(parameter).ok_or(HeaderFault::Syntax("parameter"))?;
        if !name.eq_ignore_ascii_case(TIMEOUT) {
            return Err(HeaderFault::NotUnderstood("parameter"));
        }
        if self.timeout.is_some() {
            return Err(HeaderFault::Duplicate(TIMEOUT));
        }
        let seconds = DeltaSeconds::read(value.unwrap_or_default(), TIMEOUT)?;
        if seconds.get() == 0 {
            return Err(HeaderFault::OutOfRange(TIMEOUT));
        }
        Ok(seconds)
    }
}

header_value!(Session, Session);

impl fmt::Display for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)?;
        match self.timeout {
            Some(timeout) => write!(f, "{PARAM_SEP}{TIMEOUT}{VALUE_SEP}{timeout}"),
            None => Ok(()),
        }
    }
}
