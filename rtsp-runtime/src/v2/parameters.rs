//! The `text/parameters` format (RFC 7826 App. F), the body of GET_PARAMETER and SET_PARAMETER
//! (§13.8, §13.9).

use core::fmt;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, LimitExceeded, WireError};
use broadcast_core::len::check_limit;

use super::limits::ParameterLimits;
use super::reader::Reading;
use super::value::unprinted;
use crate::lex::scan;

/// The media type (RFC 7826 §22.16).
pub(super) const TEXT_PARAMETERS: &str = "text/parameters";

const NAME_END: char = ':';
const MEDIA_TYPE_PARAMETER: char = ';';
const WHITE_SPACE: [char; 2] = [' ', '\t'];
const LF: u8 = b'\n';
const CR: u8 = b'\r';
const CRLF: &str = "\r\n";

fn within(count: usize, limit: usize, what: &'static str) -> Result<(), LimitExceeded> {
    check_limit(count as u64, limit as u64, what).map(drop)
}

/// Whether a `Content-Type` names the format, whatever its parameters are.
pub(super) fn is_text_parameters(content_type: &str) -> bool {
    let media_type = content_type.split(MEDIA_TYPE_PARAMETER).next();
    media_type.is_some_and(|name| name.trim().eq_ignore_ascii_case(TEXT_PARAMETERS))
}

/// Why a line of a `text/parameters` body cannot be used, or a value cannot be written in one.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParameterFault {
    /// The line does not end in CRLF.
    #[error("the line does not end in CRLF")]
    LineEnd,
    /// The line is not UTF-8.
    #[error("not UTF-8")]
    NotUtf8,
    /// The name is empty, or holds something other than visible ASCII characters without the colon.
    #[error("not a parameter name")]
    Name,
    /// The value holds a control character.
    #[error("a control character in the value")]
    ControlCharacter,
    /// The value begins or ends with white space, which a reader leaves out.
    #[error("white space around the value")]
    WhiteSpace,
}

impl ParameterFault {
    const fn why(self) -> &'static str {
        match self {
            Self::LineEnd => "does not end in CRLF",
            Self::NotUtf8 => "not UTF-8",
            Self::Name => "not a parameter name",
            Self::ControlCharacter => "a control character in the value",
            Self::WhiteSpace => "white space around the value",
        }
    }
}

/// Why a `text/parameters` body is refused.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParameterError {
    /// A line breaks the grammar of RFC 7826 App. F, in strict reading.
    #[error("line {line} of the parameters: {fault}")]
    #[non_exhaustive]
    Line {
        /// Which, counted from 1.
        line: usize,
        /// What is wrong with it.
        fault: ParameterFault,
    },
    /// The body is over one of the caller's [`ParameterLimits`].
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
}

/// The name of a parameter: visible ASCII characters without the colon. RFC 7826 defines none, so
/// what a name means is between the client and the server. Names compare as written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParameterName(String);

impl ParameterName {
    /// The name as written on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for ParameterName {
    type Error = ParameterFault;

    fn try_from(name: &str) -> Result<Self, ParameterFault> {
        let is_allowed = |c: char| c.is_ascii_graphic() && c != NAME_END;
        if name.is_empty() || !name.chars().all(is_allowed) {
            return Err(ParameterFault::Name);
        }
        Ok(Self(name.to_owned()))
    }
}

impl fmt::Display for ParameterName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One line: a name, with a value or without. `Debug` prints only the length of the value, which may be a
/// secret.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TextParameter {
    name: ParameterName,
    value: Option<String>,
}

impl fmt::Debug for TextParameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextParameter")
            .field("name", &self.name)
            .field("value_bytes", &unprinted(self.value.as_deref()))
            .finish()
    }
}

impl TextParameter {
    /// A name alone, which asks for the value.
    #[must_use]
    pub const fn query(name: ParameterName) -> Self {
        Self { name, value: None }
    }

    /// `name: value`. The value may be empty.
    ///
    /// # Errors
    /// [`ParameterFault::ControlCharacter`], and [`ParameterFault::WhiteSpace`] for a value with white
    /// space around it: the RFC's own examples have a space behind the colon that is not part of the
    /// value, so it would be lost.
    pub fn new(name: ParameterName, value: impl Into<String>) -> Result<Self, ParameterFault> {
        let value = value.into();
        if value.chars().any(|c| c.is_ascii_control() && c != '\t') {
            return Err(ParameterFault::ControlCharacter);
        }
        if value.trim_matches(WHITE_SPACE).len() != value.len() {
            return Err(ParameterFault::WhiteSpace);
        }
        Ok(Self {
            name,
            value: Some(value),
        })
    }

    /// The name.
    #[must_use]
    pub const fn name(&self) -> &ParameterName {
        &self.name
    }

    /// The value, without the white space around it. `None` when the line has no colon.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    fn read(line: &str) -> Result<Self, ParameterFault> {
        match scan::halves(line, NAME_END) {
            Some((name, value)) => {
                let name = name.trim_end_matches(WHITE_SPACE).try_into()?;
                Self::new(name, value.trim_matches(WHITE_SPACE))
            }
            None => line.try_into().map(Self::query),
        }
    }
}

impl fmt::Display for TextParameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)?;
        match self.value() {
            None => Ok(()),
            Some("") => write!(f, "{NAME_END}"),
            Some(value) => write!(f, "{NAME_END} {value}"),
        }
    }
}

/// The body of a GET_PARAMETER or SET_PARAMETER, or of the answer to one, in the format
/// `text/parameters` (RFC 7826 App. F): one parameter on each line. `Display` writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TextParameters(Vec<TextParameter>);

impl TextParameters {
    /// The parameters, in order.
    #[must_use]
    pub fn new(parameters: impl IntoIterator<Item = TextParameter>) -> Self {
        Self(parameters.into_iter().collect())
    }

    /// A list of names, to ask for their values or to say which are wrong.
    #[must_use]
    pub fn queries(names: impl IntoIterator<Item = ParameterName>) -> Self {
        Self::new(names.into_iter().map(TextParameter::query))
    }

    /// The parameters, in order. A name may come more than once.
    #[must_use]
    pub fn entries(&self) -> &[TextParameter] {
        &self.0
    }

    /// Whether there is none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The value of the first parameter called `name` that has one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut named = self.0.iter().filter(|entry| entry.name.as_str() == name);
        named.find_map(TextParameter::value)
    }

    /// Reads a body.
    ///
    /// # Errors
    /// [`ParameterError::Limit`] over one of `limits`, and in [`Reading::Strict`]
    /// [`ParameterError::Line`] for the first line that breaks the grammar.
    pub fn parse(
        body: &[u8],
        limits: &ParameterLimits,
        reading: Reading,
    ) -> Result<ParsedParameters, ParameterError> {
        const BYTES: &str = "bytes of parameters";
        const PARAMETERS: &str = "parameters";
        within(body.len(), limits.max_bytes, BYTES)?;
        let mut parsed = ParsedParameters::default();
        for (at, line) in body.split_inclusive(|byte| *byte == LF).enumerate() {
            let number = at.saturating_add(1);
            within(number, limits.max_parameters, PARAMETERS)?;
            let (text, is_ended) = match line {
                [text @ .., CR, LF] => (text, true),
                [text @ .., LF] => (text, false),
                text => (text, false),
            };
            let entry = core::str::from_utf8(text).map_err(|_| ParameterFault::NotUtf8);
            let entry = entry.and_then(TextParameter::read);
            let fault = match &entry {
                Err(fault) => Some(*fault),
                Ok(_) => (!is_ended).then_some(ParameterFault::LineEnd),
            };
            if let Some(fault) = fault {
                let line = number;
                match reading {
                    Reading::Strict => return Err(ParameterError::Line { line, fault }),
                    Reading::BestEffort => parsed.reports.push(ParameterReport { line, fault }),
                }
            }
            parsed.parameters.0.extend(entry);
        }
        Ok(parsed)
    }
}

impl fmt::Display for TextParameters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|entry| write!(f, "{entry}{CRLF}"))
    }
}

/// What best-effort reading found wrong with one line. The line is left out, unless only its end is
/// wrong ([`ParameterFault::LineEnd`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParameterReport {
    line: usize,
    fault: ParameterFault,
}

impl ParameterReport {
    /// Which line, counted from 1.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// What is wrong with it.
    #[must_use]
    pub const fn fault(&self) -> ParameterFault {
        self.fault
    }
}

impl From<ParameterReport> for Damage {
    fn from(report: ParameterReport) -> Self {
        let severity = match report.fault {
            ParameterFault::LineEnd => Severity::Informational,
            _ => Severity::Degraded,
        };
        let cause = InvalidField::new("line", report.fault.why());
        Self::new(DamageKind::MetadataSkipped, severity, TEXT_PARAMETERS)
            .with_cause(WireError::InvalidField(cause))
    }
}

/// Parameters that were read, and what was wrong with the body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedParameters {
    parameters: TextParameters,
    reports: Vec<ParameterReport>,
}

impl ParsedParameters {
    /// The parameters.
    #[must_use]
    pub const fn value(&self) -> &TextParameters {
        &self.parameters
    }

    /// What was wrong. Empty in strict reading.
    #[must_use]
    pub fn reports(&self) -> &[ParameterReport] {
        &self.reports
    }

    /// Both.
    #[must_use]
    pub fn into_parts(self) -> (TextParameters, Vec<ParameterReport>) {
        (self.parameters, self.reports)
    }
}
