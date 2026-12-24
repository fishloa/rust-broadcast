//! The one way every RTSP 2.0 header is read: the header names, the two reading modes, and the
//! faults and reports they produce.

use core::fmt;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, LimitExceeded, WireError};
use broadcast_core::len::check_limit;

use super::limits::HeaderLimits;
use crate::rfc2326_lex::LIST_SEP;
use crate::rfc2326_lex::scan::{self, QuoteFault};

/// The headers this module has a type for (RFC 7826 §18). Names compare without case (§20).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeaderName {
    /// `Accept-Ranges` (§18.5)
    AcceptRanges,
    /// `Connection` (§18.12)
    Connection,
    /// `CSeq` (§18.20)
    CSeq,
    /// `Date` (§18.21)
    Date,
    /// `Media-Properties` (§18.29)
    MediaProperties,
    /// `Media-Range` (§18.30)
    MediaRange,
    /// `Notify-Reason` (§18.32)
    NotifyReason,
    /// `Pipelined-Requests` (§18.33)
    PipelinedRequests,
    /// `Proxy-Supported` (§18.38)
    ProxySupported,
    /// `Range` (§18.40)
    Range,
    /// `Request-Status` (§18.42)
    RequestStatus,
    /// `Require` (§18.43)
    Require,
    /// `Retry-After` (§18.44)
    RetryAfter,
    /// `RTP-Info` (§18.45)
    RtpInfo,
    /// `Scale` (§18.46)
    Scale,
    /// `Seek-Style` (§18.47)
    SeekStyle,
    /// `Session` (§18.49)
    Session,
    /// `Speed` (§18.50)
    Speed,
    /// `Supported` (§18.51)
    Supported,
    /// `Terminate-Reason` (§18.52)
    TerminateReason,
    /// `Timestamp` (§18.53)
    Timestamp,
    /// `Transport` (§18.54)
    Transport,
    /// `Unsupported` (§18.55)
    Unsupported,
}

impl HeaderName {
    /// Every header this module types.
    pub const ALL: &'static [Self] = &[
        Self::AcceptRanges,
        Self::Connection,
        Self::CSeq,
        Self::Date,
        Self::MediaProperties,
        Self::MediaRange,
        Self::NotifyReason,
        Self::PipelinedRequests,
        Self::ProxySupported,
        Self::Range,
        Self::RequestStatus,
        Self::Require,
        Self::RetryAfter,
        Self::RtpInfo,
        Self::Scale,
        Self::SeekStyle,
        Self::Session,
        Self::Speed,
        Self::Supported,
        Self::TerminateReason,
        Self::Timestamp,
        Self::Transport,
        Self::Unsupported,
    ];

    /// The name as RFC 7826 §20.2.3 spells it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AcceptRanges => "Accept-Ranges",
            Self::Connection => "Connection",
            Self::CSeq => "CSeq",
            Self::Date => "Date",
            Self::MediaProperties => "Media-Properties",
            Self::MediaRange => "Media-Range",
            Self::NotifyReason => "Notify-Reason",
            Self::PipelinedRequests => "Pipelined-Requests",
            Self::ProxySupported => "Proxy-Supported",
            Self::Range => "Range",
            Self::RequestStatus => "Request-Status",
            Self::Require => "Require",
            Self::RetryAfter => "Retry-After",
            Self::RtpInfo => "RTP-Info",
            Self::Scale => "Scale",
            Self::SeekStyle => "Seek-Style",
            Self::Session => "Session",
            Self::Speed => "Speed",
            Self::Supported => "Supported",
            Self::TerminateReason => "Terminate-Reason",
            Self::Timestamp => "Timestamp",
            Self::Transport => "Transport",
            Self::Unsupported => "Unsupported",
        }
    }

    /// The typed header a received field name stands for, in any case. A near miss such as the
    /// `Accept-Range` of RFC 7826 App. A is some other header, hence `None`.
    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|header| header.name().eq_ignore_ascii_case(name))
    }
}

broadcast_core::impl_spec_display!(HeaderName);

/// What a reader does with a part of a header that breaks RFC 7826.
///
/// Both modes run the same parser. Either way a header over a [`HeaderLimits`] value, or one with
/// nothing usable left, is an error.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reading {
    /// Leave the part out, report it, and keep the rest. For a client reading a server.
    BestEffort,
    /// Refuse the header at its first broken part. For a server, which answers 400.
    Strict,
}

impl Reading {
    /// A stable label for the mode.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::BestEffort => "best effort",
            Self::Strict => "strict",
        }
    }
}

broadcast_core::impl_spec_display!(Reading);

/// What is wrong with a header value, or with a value offered to one of the constructors here. The
/// text names the part in the RFC's own terms.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HeaderFault {
    /// The value is not UTF-8 (RFC 7826 §20).
    #[error("not UTF-8")]
    NotUtf8,
    /// A control character, or a line break that does not start a continuation line.
    #[error("a control character")]
    ControlCharacter,
    /// The header needs a value and has none.
    #[error("no value")]
    Empty,
    /// Two separators in a row, or one at an end. Reported once per list.
    #[error("an empty element")]
    EmptyElement,
    /// A quoted-string without its closing quote.
    #[error("an unterminated quoted-string")]
    UnterminatedQuote,
    /// The part does not follow the grammar of RFC 7826 §20.
    #[error("{0}: not the RFC 7826 syntax")]
    Syntax(&'static str),
    /// The part is well formed and its value is not allowed.
    #[error("{0}: value out of range")]
    OutOfRange(&'static str),
    /// The part may appear once and appears again.
    #[error("{0}: given more than once")]
    Duplicate(&'static str),
    /// The part is mandatory.
    #[error("{0}: missing")]
    Missing(&'static str),
    /// The part is legal and this crate does not implement it.
    #[error("{0}: not understood")]
    NotUnderstood(&'static str),
    /// The part cannot be combined with another one that is present.
    #[error("{0}: contradicts another part")]
    Conflict(&'static str),
    /// A [`HeaderLimits`] value was exceeded.
    #[error(transparent)]
    Limit(#[from] LimitExceeded),
}

impl HeaderFault {
    fn wire_error(self) -> WireError {
        const VALUE: &str = "value";
        let (part, reason) = match self {
            Self::Limit(limit) => return WireError::LimitExceeded(limit),
            Self::NotUtf8 => (VALUE, "not UTF-8"),
            Self::ControlCharacter => (VALUE, "a control character"),
            Self::Empty => (VALUE, "no value"),
            Self::EmptyElement => (VALUE, "an empty element"),
            Self::UnterminatedQuote => (VALUE, "an unterminated quoted-string"),
            Self::Syntax(part) => (part, "not the RFC 7826 syntax"),
            Self::OutOfRange(part) => (part, "value out of range"),
            Self::Duplicate(part) => (part, "given more than once"),
            Self::Missing(part) => (part, "missing"),
            Self::NotUnderstood(part) => (part, "not understood"),
            Self::Conflict(part) => (part, "contradicts another part"),
        };
        WireError::InvalidField(InvalidField::new(part, reason))
    }
}

/// A header that could not be used, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid {header} header: {fault}")]
pub struct HeaderError {
    header: HeaderName,
    #[source]
    fault: HeaderFault,
}

impl HeaderError {
    /// The header that was refused.
    #[must_use]
    pub const fn header(&self) -> HeaderName {
        self.header
    }

    /// What is wrong with it.
    #[must_use]
    pub const fn fault(&self) -> HeaderFault {
        self.fault
    }
}

impl From<HeaderError> for Damage {
    /// For a client that goes on without the header.
    fn from(error: HeaderError) -> Self {
        let kind = match error.fault {
            HeaderFault::Limit(_) => DamageKind::LimitReached,
            _ => DamageKind::MetadataSkipped,
        };
        Damage::new(kind, Severity::Degraded, error.header.name())
            .with_cause(error.fault.wire_error())
    }
}

/// One part of a header that was left out of the parsed value, or read differently from how it was
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderReport {
    header: HeaderName,
    fault: HeaderFault,
    severity: Severity,
}

impl HeaderReport {
    /// The header it was in.
    #[must_use]
    pub const fn header(&self) -> HeaderName {
        self.header
    }

    /// What is wrong with it.
    #[must_use]
    pub const fn fault(&self) -> HeaderFault {
        self.fault
    }

    /// [`Severity::Informational`] when the RFC itself says to ignore the part, which happens in
    /// both modes; [`Severity::Degraded`] for a broken part.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }
}

impl From<HeaderReport> for Damage {
    fn from(report: HeaderReport) -> Self {
        Damage::new(
            DamageKind::MetadataSkipped,
            report.severity,
            report.header.name(),
        )
        .with_cause(report.fault.wire_error())
    }
}

/// A header value and what was left out of it.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed<T> {
    value: T,
    reports: Vec<HeaderReport>,
}

impl<T> Parsed<T> {
    /// The typed value.
    pub const fn value(&self) -> &T {
        &self.value
    }

    /// What was left out, in the order it was met.
    #[must_use]
    pub fn reports(&self) -> &[HeaderReport] {
        &self.reports
    }

    /// The value and the reports.
    #[must_use]
    pub fn into_parts(self) -> (T, Vec<HeaderReport>) {
        (self.value, self.reports)
    }
}

pub(super) struct Reader<'l> {
    header: HeaderName,
    limits: &'l HeaderLimits,
    reading: Reading,
    reports: Vec<HeaderReport>,
}

impl Reader<'_> {
    /// A broken part the caller leaves out: the error to stop with in strict reading.
    pub(super) fn leave_out(&mut self, fault: HeaderFault) -> Result<(), HeaderFault> {
        if self.reading == Reading::Strict || matches!(fault, HeaderFault::Limit(_)) {
            return Err(fault);
        }
        self.push(fault, Severity::Degraded);
        Ok(())
    }

    /// A part the RFC says to ignore.
    pub(super) fn ignore(&mut self, fault: HeaderFault) {
        self.push(fault, Severity::Informational);
    }

    fn push(&mut self, fault: HeaderFault, severity: Severity) {
        self.reports.push(HeaderReport {
            header: self.header,
            fault,
            severity,
        });
    }

    /// The value of a part that can be left out, or `None` once its fault is reported.
    pub(super) fn keep<T>(
        &mut self,
        part: Result<T, HeaderFault>,
    ) -> Result<Option<T>, HeaderFault> {
        match part {
            Ok(value) => Ok(Some(value)),
            Err(fault) => self.leave_out(fault).map(|()| None),
        }
    }

    /// The non-empty elements of a `,` separated list; none for an empty text.
    pub(super) fn elements<'a>(&mut self, text: &'a str) -> Result<Vec<&'a str>, HeaderFault> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let elements = self.pieces(text, LIST_SEP, self.limits.max_list_items, "list elements")?;
        if elements.is_empty() {
            return Err(HeaderFault::EmptyElement);
        }
        Ok(elements)
    }

    /// The non-empty pieces around `sep`, at most the caller's number of parameters.
    pub(super) fn parameters<'a>(
        &mut self,
        text: &'a str,
        sep: char,
    ) -> Result<Vec<&'a str>, HeaderFault> {
        self.pieces(text, sep, self.limits.max_parameters, "parameters")
    }

    fn pieces<'a>(
        &mut self,
        text: &'a str,
        sep: char,
        limit: usize,
        what: &'static str,
    ) -> Result<Vec<&'a str>, HeaderFault> {
        let mut pieces = scan::split_list(text, sep);
        within(pieces.len(), limit, what)?;
        if pieces.iter().any(|piece| piece.is_empty()) {
            self.leave_out(HeaderFault::EmptyElement)?;
        }
        pieces.retain(|piece| !piece.is_empty());
        Ok(pieces)
    }

    /// Counts one more parameter against the caller's limit.
    pub(super) fn count_parameter(&self, count: &mut usize) -> Result<(), HeaderFault> {
        *count = count.saturating_add(1);
        within(*count, self.limits.max_parameters, "parameters")
    }

    /// Every element of a list that `read` accepts. A list of which none is left is an error, the
    /// first one met, because an empty value means something else (a query).
    pub(super) fn list<T>(
        &mut self,
        text: &str,
        mut read: impl FnMut(&str, &mut Self) -> Result<T, HeaderFault>,
    ) -> Result<Vec<T>, HeaderFault> {
        let mut out = Vec::new();
        let mut first_fault = None;
        for element in self.elements(text)? {
            match read(element, self) {
                Ok(value) => out.push(value),
                Err(fault) => {
                    self.leave_out(fault)?;
                    first_fault = first_fault.or(Some(fault));
                }
            }
        }
        if out.is_empty() {
            return Err(first_fault.unwrap_or(HeaderFault::Empty));
        }
        Ok(out)
    }
}

fn within(value: usize, limit: usize, what: &'static str) -> Result<(), HeaderFault> {
    let wide = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    check_limit(wide(value), wide(limit), what)?;
    Ok(())
}

/// Reads one header value: size limit, UTF-8, unfolding, then `read` on the clean text.
pub(super) fn parse_with<T>(
    header: HeaderName,
    value: &[u8],
    limits: &HeaderLimits,
    reading: Reading,
    read: impl FnOnce(&str, &mut Reader<'_>) -> Result<T, HeaderFault>,
) -> Result<Parsed<T>, HeaderError> {
    let mut reader = Reader {
        header,
        limits,
        reading,
        reports: Vec::new(),
    };
    let parsed = within(value.len(), limits.max_value_bytes, "header value bytes")
        .and_then(|()| core::str::from_utf8(value).map_err(|_| HeaderFault::NotUtf8))
        .and_then(|text| scan::unfold(text).ok_or(HeaderFault::ControlCharacter))
        .and_then(|text| read(&text, &mut reader));
    match parsed {
        Ok(value) => Ok(Parsed {
            value,
            reports: reader.reports,
        }),
        Err(fault) => Err(HeaderError { header, fault }),
    }
}

/// The fault of a quoted-string that is part of `what`.
pub(super) fn quote_fault(fault: QuoteFault, what: &'static str) -> HeaderFault {
    match fault {
        QuoteFault::Unterminated => HeaderFault::UnterminatedQuote,
        QuoteFault::Malformed => HeaderFault::Syntax(what),
    }
}

/// `text` as `what`, when it is one whole quoted-string.
pub(super) fn quoted(text: &str, what: &'static str) -> Result<String, HeaderFault> {
    scan::unquote_whole(text)
        .ok_or(HeaderFault::Syntax(what))?
        .map_err(|fault| quote_fault(fault, what))
}

/// Stores a parameter that may appear once.
pub(super) fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    what: &'static str,
) -> Result<(), HeaderFault> {
    if slot.is_some() {
        return Err(HeaderFault::Duplicate(what));
    }
    *slot = Some(value);
    Ok(())
}

/// Writes `items` separated by `, `.
pub(super) fn write_list<T: fmt::Display>(
    f: &mut fmt::Formatter<'_>,
    items: impl IntoIterator<Item = T>,
) -> fmt::Result {
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{item}")?;
    }
    Ok(())
}

/// Gives a header value type its `HEADER` and its `parse`, over the type's private
/// `read(&str, &mut Reader)`.
macro_rules! header_value {
    ($ty:ty, $header:ident) => {
        impl $ty {
            /// The header this is the value of.
            pub const HEADER: $crate::v2::HeaderName = $crate::v2::HeaderName::$header;

            /// Reads a received field value; continuation lines may still be folded.
            ///
            /// # Errors
            /// [`HeaderError`](crate::v2::HeaderError) when nothing usable is left, when a limit is
            /// exceeded, and in [`Reading::Strict`](crate::v2::Reading::Strict) for any broken part.
            pub fn parse(
                value: impl AsRef<[u8]>,
                limits: &$crate::v2::HeaderLimits,
                reading: $crate::v2::Reading,
            ) -> Result<$crate::v2::Parsed<Self>, $crate::v2::HeaderError> {
                $crate::v2::reader::parse_with(
                    Self::HEADER,
                    value.as_ref(),
                    limits,
                    reading,
                    Self::read,
                )
            }
        }
    };
}
pub(super) use header_value;

/// The parts of an enum with an extension token that follow from its `name()`: `as_str`, the
/// reader, and `Display`. The enum's RFC names compare as `$same` says.
macro_rules! open_token {
    ($ty:ident, $what:literal, $same:expr, [$($known:ident),+ $(,)?]) => {
        impl $ty {
            /// The token as written on the wire.
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    Self::Extension(token) => token.as_str(),
                    known => known.name(),
                }
            }

            fn from_token(text: &str) -> Result<Self, $crate::v2::HeaderFault> {
                let same: fn(&str, &str) -> bool = $same;
                match [$(Self::$known),+].into_iter().find(|known| same(known.name(), text)) {
                    Some(known) => Ok(known),
                    None => $crate::v2::ExtensionToken::new(text, $what).map(Self::Extension),
                }
            }
        }

        impl TryFrom<&str> for $ty {
            type Error = $crate::v2::HeaderFault;

            /// The value `text` names; a token RFC 7826 does not define is the extension.
            fn try_from(text: &str) -> Result<Self, $crate::v2::HeaderFault> {
                Self::from_token(text)
            }
        }

        impl core::fmt::Display for $ty {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}
pub(super) use open_token;
