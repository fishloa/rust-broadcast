//! The headers that steer a session: feature tags (RFC 7826 §4.5), `Connection` (§18.12), `Date`
//! (§18.21), `Notify-Reason` (§18.32), `Request-Status` (§18.42), `Retry-After` (§18.44),
//! `Terminate-Reason` (§18.52) and `Timestamp` (§18.53).

use core::fmt;
use core::time::Duration;

use super::instant::{UtcSecond, UtcTime};
use super::reader::{HeaderFault, Reader, header_value, open_token, quoted, set_once, write_list};
use super::value::{
    CSeq, DeltaSeconds, ExtensionToken, Parameter, read_decimal, writable, write_fraction,
};
use crate::StatusCode;
use crate::lex::scan::{self, Cursor};
use crate::lex::{PARAM_SEP, VALUE_SEP};

/// A feature tag (RFC 7826 §4.5, registered in §22.1). Tags are compared as written.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FeatureTag {
    /// `play.basic`: the minimal playback implementation of §11.1.
    PlayBasic,
    /// `play.scale`: the `Scale` header.
    PlayScale,
    /// `play.speed`: the `Speed` header.
    PlaySpeed,
    /// `setup.rtp.rtcp.mux`: RTP and RTCP on one flow (App. C.1.6.4).
    SetupRtpRtcpMux,
    /// A tag RFC 7826 does not define.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl FeatureTag {
    /// The RFC 7826 tag, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::PlayBasic => "play.basic",
            Self::PlayScale => "play.scale",
            Self::PlaySpeed => "play.speed",
            Self::SetupRtpRtcpMux => "setup.rtp.rtcp.mux",
            Self::Extension(_) => "extension",
        }
    }
}

open_token!(
    FeatureTag,
    "feature-tag",
    |known, text| known == text,
    [PlayBasic, PlayScale, PlaySpeed, SetupRtpRtcpMux]
);

impl fmt::Display for FeatureTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

macro_rules! feature_tags {
    ($(#[$doc:meta])* $ty:ident, $empty:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $ty(Vec<FeatureTag>);

        impl $ty {
            /// The tags, in order.
            ///
            /// # Errors
            /// [`HeaderFault::Empty`] for no tag, when the grammar of this header wants one.
            pub fn new(tags: impl IntoIterator<Item = FeatureTag>) -> Result<Self, HeaderFault> {
                let tags: Vec<_> = tags.into_iter().collect();
                if tags.is_empty() && !$empty {
                    return Err(HeaderFault::Empty);
                }
                Ok(Self(tags))
            }

            /// The tags, in order.
            #[must_use]
            pub fn tags(&self) -> &[FeatureTag] {
                &self.0
            }

            fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
                if text.is_empty() {
                    return Self::new([]);
                }
                Self::new(cx.list(text, |tag, _| FeatureTag::try_from(tag))?)
            }
        }

        header_value!($ty, $ty);

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write_list(f, &self.0)
            }
        }
    };
}

feature_tags!(
    /// The `Supported` header (RFC 7826 §18.51): every feature its sender has. It may be empty.
    Supported,
    true
);
impl Supported {
    /// The same features and `tag`, which comes first if it was not there.
    pub(super) fn including(mut self, tag: FeatureTag) -> Self {
        if !self.0.contains(&tag) {
            self.0.insert(0, tag);
        }
        self
    }
}

feature_tags!(
    /// The `Proxy-Supported` header (RFC 7826 §18.38): what the proxies on the way support, copied
    /// into the response by the server. It may be empty.
    ProxySupported,
    true
);
feature_tags!(
    /// The `Require` header (RFC 7826 §18.43): features the receiver must have, or answer 551.
    Require,
    false
);
feature_tags!(
    /// The `Unsupported` header (RFC 7826 §18.55): the required features the sender lacks.
    Unsupported,
    false
);

/// One option of the `Connection` header (RFC 7826 §18.12).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConnectionOption {
    /// `close`: the connection ends after this response.
    Close,
    /// An option RFC 7826 does not define.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl ConnectionOption {
    /// The RFC 7826 token, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::Extension(_) => "extension",
        }
    }
}

open_token!(
    ConnectionOption,
    "connection-token",
    str::eq_ignore_ascii_case,
    [Close]
);

impl fmt::Display for ConnectionOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `Connection` header (RFC 7826 §18.12).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Connection(Vec<ConnectionOption>);

impl Connection {
    /// `Connection: close`.
    #[must_use]
    pub fn close() -> Self {
        Self(vec![ConnectionOption::Close])
    }

    /// The options, in order.
    ///
    /// # Errors
    /// [`HeaderFault::Empty`] for no option; the grammar wants one.
    pub fn new(options: impl IntoIterator<Item = ConnectionOption>) -> Result<Self, HeaderFault> {
        let options: Vec<_> = options.into_iter().collect();
        if options.is_empty() {
            return Err(HeaderFault::Empty);
        }
        Ok(Self(options))
    }

    /// The options, in order.
    #[must_use]
    pub fn options(&self) -> &[ConnectionOption] {
        &self.0
    }

    /// Whether the sender closes the connection after this request and response.
    #[must_use]
    pub fn closes(&self) -> bool {
        self.0.contains(&ConnectionOption::Close)
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::new(cx.list(text, |option, _| ConnectionOption::try_from(option))?)
    }
}

header_value!(Connection, Connection);

impl fmt::Display for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_list(f, &self.0)
    }
}

const DATE_TIME: &str = "date-time";

/// The `Date` header (RFC 7826 §18.21): an RFC 5322 date-time in whole seconds, in the years 0 to
/// 9999. It holds a leap second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Date(UtcSecond);

impl Date {
    /// The second `at` is in. The header has no fraction, and §18.21 does not want a date later
    /// than the message.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] before the year 0, which the format cannot write.
    pub fn new(at: jiff::Timestamp) -> Result<Self, HeaderFault> {
        UtcSecond::containing(at)
            .map(Self)
            .ok_or(HeaderFault::OutOfRange(DATE_TIME))
    }

    /// Whether this is a leap second, `23:59:60` UTC.
    #[must_use]
    pub const fn is_leap_second(self) -> bool {
        self.0.is_leap()
    }

    /// The instant.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for the two values a [`jiff::Timestamp`] cannot hold: a leap
    /// second, and the last day or so of the year 9999.
    pub fn timestamp(self) -> Result<jiff::Timestamp, HeaderFault> {
        self.0.timestamp()
    }

    /// How long after this date `time` is, or nothing when it is not after it. Both may be times that a
    /// [`jiff::Timestamp`] cannot hold.
    pub(super) fn until(self, time: UtcTime) -> Duration {
        time.after(self.0)
    }

    /// RFC 5322 §3.3 wants the day of the week to be the one of the date. The date of the REDIRECT
    /// example in RFC 7826 §13.10 has the wrong one, and it is the date that is kept.
    pub(super) fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let (second, weekday_matches) = UtcSecond::read_rfc5322(text, DATE_TIME)?;
        if !weekday_matches {
            cx.ignore(HeaderFault::Conflict("day-name"));
        }
        Ok(Self(second))
    }
}

header_value!(Date, Date);

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const FORMAT: &str = "%a, %d %b %Y %H:%M";
        write!(f, "{}", self.0.civil().strftime(FORMAT))?;
        write!(f, ":{:02} +0000", self.0.second())
    }
}

/// The `Retry-After` header (RFC 7826 §18.44).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RetryAfter {
    /// Not before this time.
    At(Date),
    /// Not before this long after the response.
    In(DeltaSeconds),
}

impl RetryAfter {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::At(_) => "date",
            Self::In(_) => "delta-seconds",
        }
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        match DeltaSeconds::read(text, "delta-seconds") {
            Ok(delay) => Ok(Self::In(delay)),
            Err(_) => Date::read(text, cx).map(Self::At),
        }
    }
}

header_value!(RetryAfter, RetryAfter);

impl fmt::Display for RetryAfter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At(date) => write!(f, "{date}"),
            Self::In(delay) => write!(f, "{delay}"),
        }
    }
}

/// The `Notify-Reason` header (RFC 7826 §18.32): why the server sent PLAY_NOTIFY. An extension is
/// answered 465 (§13.5).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NotifyReason {
    /// The requested range has been delivered, or cannot be.
    EndOfStream,
    /// The media properties changed.
    MediaPropertiesUpdate,
    /// The server changed the scale.
    ScaleChange,
    /// A reason RFC 7826 does not define.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl NotifyReason {
    /// The RFC 7826 token, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EndOfStream => "end-of-stream",
            Self::MediaPropertiesUpdate => "media-properties-update",
            Self::ScaleChange => "scale-change",
            Self::Extension(_) => "extension",
        }
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::from_token(text)
    }
}

open_token!(
    NotifyReason,
    "notify reason",
    str::eq_ignore_ascii_case,
    [EndOfStream, MediaPropertiesUpdate, ScaleChange]
);

impl fmt::Display for NotifyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
header_value!(NotifyReason, NotifyReason);

const STATUS_DIGITS: usize = 3;

/// The `Request-Status` header (RFC 7826 §18.42): how a request that took time to finish ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestStatus {
    cseq: CSeq,
    status: StatusCode,
    reason: String,
}

impl RequestStatus {
    /// The outcome of request `cseq`. The reason is written without escapes, as §20.2.3 has it.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when `reason` is empty or holds a control character.
    pub fn new(
        cseq: CSeq,
        status: StatusCode,
        reason: impl Into<String>,
    ) -> Result<Self, HeaderFault> {
        let reason = writable(reason.into(), "reason")?;
        if reason.is_empty() {
            return Err(HeaderFault::Syntax("reason"));
        }
        Ok(Self {
            cseq,
            status,
            reason,
        })
    }

    /// The same outcome of another request.
    pub(super) fn about(mut self, cseq: CSeq) -> Self {
        self.cseq = cseq;
        self
    }

    /// The `CSeq` of the request.
    #[must_use]
    pub const fn cseq(&self) -> CSeq {
        self.cseq
    }

    /// Its final status.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// The reason phrase.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut cursor = Cursor::new(text);
        if !cursor.assignment("cseq") {
            return Err(HeaderFault::Missing("cseq"));
        }
        let cseq = CSeq::from_digits(cursor.run(&[]))?;
        cursor.skip_ws();
        if !cursor.assignment("status") {
            return Err(HeaderFault::Missing("status"));
        }
        let code = cursor.run(&[]);
        let status = scan::number(code, STATUS_DIGITS)
            .and_then(|code| u16::try_from(code).ok())
            .and_then(|code| StatusCode::from_code(code).ok())
            .ok_or(HeaderFault::Syntax("status"))?;
        cursor.skip_ws();
        if !cursor.assignment("reason") {
            return Err(HeaderFault::Missing("reason"));
        }
        let reason =
            scan::between_outer_quotes(cursor.rest()).ok_or(HeaderFault::Syntax("reason"))?;
        Self::new(cseq, status, reason)
    }
}

header_value!(RequestStatus, RequestStatus);

impl fmt::Display for RequestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cseq={} status={} reason=\"{}\"",
            self.cseq,
            self.status.code(),
            self.reason
        )
    }
}

/// Why the server ends a session (RFC 7826 §18.52).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TerminateCause {
    /// The session was kept alive for too long.
    SessionTimeout,
    /// The server is being shut down.
    ServerAdmin,
    /// The server cannot recover from an error.
    InternalError,
    /// A reason RFC 7826 does not define.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl TerminateCause {
    /// The RFC 7826 token, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SessionTimeout => "Session-Timeout",
            Self::ServerAdmin => "Server-Admin",
            Self::InternalError => "Internal-Error",
            Self::Extension(_) => "extension",
        }
    }
}

open_token!(
    TerminateCause,
    "TR-Reason",
    str::eq_ignore_ascii_case,
    [SessionTimeout, ServerAdmin, InternalError]
);

impl fmt::Display for TerminateCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

const TIME: &str = "time";
const USER_MSG: &str = "user-msg";

/// The `Terminate-Reason` header (RFC 7826 §18.52) of a REDIRECT or a server's TEARDOWN.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TerminateReason {
    cause: TerminateCause,
    time: Option<UtcTime>,
    user_message: Option<String>,
    extensions: Vec<Parameter>,
}

impl TerminateReason {
    /// A reason with no parameters.
    #[must_use]
    pub const fn new(cause: TerminateCause) -> Self {
        Self {
            cause,
            time: None,
            user_message: None,
            extensions: Vec::new(),
        }
    }

    /// The same reason with the time the server stops providing the service.
    #[must_use]
    pub fn with_time(mut self, time: UtcTime) -> Self {
        self.time = Some(time);
        self
    }

    /// The same reason with a message to show to the user.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when it holds a control character.
    pub fn with_user_message(mut self, message: impl Into<String>) -> Result<Self, HeaderFault> {
        self.user_message = Some(writable(message.into(), USER_MSG)?);
        Ok(self)
    }

    /// The same reason with a parameter RFC 7826 does not define.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] for a name the header gives a meaning.
    pub fn with_extension(mut self, parameter: Parameter) -> Result<Self, HeaderFault> {
        self.extensions
            .push(parameter.unless_named(&[TIME, USER_MSG])?);
        Ok(self)
    }

    /// The reason.
    #[must_use]
    pub const fn cause(&self) -> &TerminateCause {
        &self.cause
    }

    /// When the server stops providing the service, on the server's clock.
    #[must_use]
    pub const fn time(&self) -> Option<UtcTime> {
        self.time
    }

    /// The message for the user.
    #[must_use]
    pub fn user_message(&self) -> Option<&str> {
        self.user_message.as_deref()
    }

    /// The parameters RFC 7826 does not define.
    #[must_use]
    pub fn extensions(&self) -> &[Parameter] {
        &self.extensions
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut pieces = cx.parameters(text, PARAM_SEP)?.into_iter();
        let cause = pieces.next().ok_or(HeaderFault::Empty)?;
        let mut reason = Self::new(TerminateCause::try_from(cause)?);
        for piece in pieces {
            let added = reason.add(piece);
            cx.keep(added)?;
        }
        Ok(reason)
    }

    fn add(&mut self, parameter: &str) -> Result<(), HeaderFault> {
        let (name, value) =
            scan::name_value(parameter).ok_or(HeaderFault::Syntax("TR-Parameter"))?;
        if name.eq_ignore_ascii_case(TIME) {
            let time = UtcTime::read(value.unwrap_or_default())?;
            return set_once(&mut self.time, time, TIME);
        }
        if name.eq_ignore_ascii_case(USER_MSG) {
            let message = quoted(value.unwrap_or_default(), USER_MSG)?;
            return set_once(&mut self.user_message, message, USER_MSG);
        }
        self.extensions.push(Parameter::read(name, value)?);
        Ok(())
    }
}

header_value!(TerminateReason, TerminateReason);

impl fmt::Display for TerminateReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.cause)?;
        if let Some(time) = self.time {
            write!(f, "{PARAM_SEP}{TIME}{VALUE_SEP}{time}")?;
        }
        if let Some(message) = &self.user_message {
            write!(
                f,
                "{PARAM_SEP}{USER_MSG}{VALUE_SEP}{}",
                scan::quote(message)
            )?;
        }
        for parameter in &self.extensions {
            write!(f, "{PARAM_SEP}{parameter}")?;
        }
        Ok(())
    }
}

const TIMESTAMP_INTEGER_DIGITS: usize = 19;
const DELAY_INTEGER_DIGITS: usize = 9;
const TIMESTAMP_FRACTION_DIGITS: usize = 9;
const DELAY_MAX_SECONDS: u64 = 999_999_999;
const DECIMAL_POINT: char = '.';

/// The `Timestamp` header (RFC 7826 §18.53). The value means something only to the agent that sent
/// the request; the responder returns it character for character, so it is kept as text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Timestamp {
    value: String,
    delay: Option<Duration>,
}

/// `*max_digits DIGIT ["." *9DIGIT]`: either side of the point may be empty (RFC 7826 §20.2.3).
fn is_loose_decimal(text: &str, max_digits: usize) -> bool {
    let digits = |part: &str, max| part.is_empty() || scan::number(part, max).is_some();
    match scan::halves(text, DECIMAL_POINT) {
        Some((units, fraction)) => {
            digits(units, max_digits) && digits(fraction, TIMESTAMP_FRACTION_DIGITS)
        }
        None => digits(text, max_digits),
    }
}

impl Timestamp {
    /// A request's timestamp: up to 19 digits, and up to 9 more after a point.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] for anything else.
    pub fn new(value: impl Into<String>) -> Result<Self, HeaderFault> {
        let value = value.into();
        if !is_loose_decimal(&value, TIMESTAMP_INTEGER_DIGITS) {
            return Err(HeaderFault::Syntax("timestamp-value"));
        }
        Ok(Self { value, delay: None })
    }

    /// The same timestamp in the response, with the time since the request arrived.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above nine digits of seconds, [`HeaderFault::Conflict`] when the
    /// value is empty, because the delay would be read as the value.
    pub fn with_delay(self, delay: Duration) -> Result<Self, HeaderFault> {
        if self.value.is_empty() {
            return Err(HeaderFault::Conflict("delay"));
        }
        if delay.as_secs() > DELAY_MAX_SECONDS {
            return Err(HeaderFault::OutOfRange("delay"));
        }
        Ok(Self {
            delay: Some(delay),
            ..self
        })
    }

    /// The value, as the sender wrote it.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The time the responder held the request.
    #[must_use]
    pub const fn delay(&self) -> Option<Duration> {
        self.delay
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut cursor = Cursor::new(text);
        let timestamp = Self::new(cursor.run(&[]))?;
        cursor.skip_ws();
        if cursor.is_end() {
            return Ok(timestamp);
        }
        let delay = read_delay(cursor.rest());
        match cx.keep(delay)? {
            Some(delay) => timestamp.with_delay(delay),
            None => Ok(timestamp),
        }
    }
}

fn read_delay(text: &str) -> Result<Duration, HeaderFault> {
    const SYNTAX: HeaderFault = HeaderFault::Syntax("delay");
    if !is_loose_decimal(text, DELAY_INTEGER_DIGITS) {
        return Err(SYNTAX);
    }
    let (units, fraction) = scan::halves(text, DECIMAL_POINT).unwrap_or((text, ""));
    let whole = format!("0{units}{DECIMAL_POINT}{fraction}");
    let whole = whole.strip_suffix(DECIMAL_POINT).unwrap_or(&whole);
    let (seconds, nanos) = read_decimal(whole, TIMESTAMP_INTEGER_DIGITS).ok_or(SYNTAX)?;
    Ok(Duration::new(seconds, nanos))
}

header_value!(Timestamp, Timestamp);

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.value)?;
        match self.delay {
            Some(delay) => {
                write!(f, " {}", delay.as_secs())?;
                write_fraction(f, delay.subsec_nanos())
            }
            None => Ok(()),
        }
    }
}
