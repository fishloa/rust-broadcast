//! What the host answers a request with. The constructors take what RFC 7826 makes mandatory (§18,
//! Figures 2 to 5; §13.3, §13.4, §13.6, §17), so an answer without it cannot be built.

use std::collections::BTreeSet;

use rtsp_types::headers::{self, HeaderName as WireName};
use url::Url;

use crate::error::header_value;
use crate::lex::scan;
use crate::v2::parameters::TEXT_PARAMETERS;
use crate::v2::value::{Unprinted, Veiled};
use crate::v2::{
    AcceptRanges, DeltaSeconds, HeaderFault, HeaderName, MediaProperties, MediaRange, NptTime,
    ParameterName, RetryAfter, RtpInfo, Scale, SeekStyle, Speed, TextParameter, TextParameters,
    TimeRange, TransportSpec, Unsupported, Validators,
};
use crate::{Method, StatusCode};

pub(super) type Headers = Vec<(WireName, String)>;

/// Why an answer cannot be built, or does not fit the request. The request is still open.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    /// A header that is mandatory here is missing, or has no value.
    #[error("the answer needs a {0} header")]
    Missing(HeaderName),
    /// A value cannot be written in a header.
    #[error("invalid header value")]
    Header(#[from] HeaderFault),
    /// The answer is one to another method. A PLAY is refused with [`PlayErrorAnswer`].
    #[error("not an answer to this request")]
    WrongKind,
    /// This status is not for the host to send, or needs a header that this constructor does not take.
    #[error("{} cannot be sent this way", .0.code())]
    Status(StatusCode),
    /// The transport is not one of those the event offered.
    #[error("the transport was not offered: {0}")]
    Transport(&'static str),
    /// `Range` has no start, or the start is `now` (RFC 7826 §13.4.6).
    #[error("the Range needs an explicit start")]
    ImplicitStart,
    /// `Range` is not in the format of the request, or in one the client said it can read
    /// (RFC 7826 §13.4.1, §18.5).
    #[error("the Range is not in a format the client asked for")]
    RangeFormat,
    /// The media has no time format that the client can read. The request is to be answered with
    /// [`ErrorAnswer::range_format`] (RFC 7826 §13.3).
    #[error("no time format in common with the client")]
    NoCommonFormat,
    /// `RTP-Info` names a stream that the session does not have, or has values although the session does
    /// not play (RFC 7826 §18.45).
    #[error("the RTP-Info cannot be sent: {0}")]
    RtpInfo(&'static str),
    /// Another aggregate control URI than that of the session.
    #[error("not the aggregate control URI of the session")]
    Aggregate,
    /// A `Location` with nothing but a host (RFC 7826 §17.3).
    #[error("the Location names no resource")]
    Location,
    /// A parameter of the request has no value in the answer (RFC 7826 §13.8).
    #[error("the answer has no value for the parameter {0}")]
    NoValue(ParameterName),
    /// The answer is about a parameter that the request did not name.
    #[error("the request does not name the parameter {0}")]
    NotAsked(ParameterName),
    /// The answer to a request with parameters may have nothing but parameters in its body, and with a
    /// 451 has to name those that are not understood (RFC 7826 §13.8, §13.9). Use
    /// [`ErrorAnswer::parameters_not_understood`] and [`ErrorAnswer::parameters_read_only`].
    #[error("the body has to name the parameters that are wrong, and nothing else")]
    ParameterBody,
}

/// How much media there is, for the `Media-Range` header (RFC 7826 §18.30).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaExtent {
    /// The media neither progresses with time nor changed since the client was last told: no header.
    Unchanged,
    /// The ranges there are now, in every format of `Accept-Ranges`. Mandatory for media that is
    /// time-progressing, and for dynamic media after a change.
    Now(MediaRange),
}

impl MediaExtent {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Now(_) => "now",
        }
    }

    pub(super) fn covers(&self, formats: &AcceptRanges) -> bool {
        match self {
            Self::Unchanged => true,
            Self::Now(range) => formats.formats().iter().all(|format| {
                let mut ranges = range.ranges().iter();
                ranges.any(|range| range.format() == *format)
            }),
        }
    }

    fn write(&self, headers: &mut Headers) {
        if let Self::Now(range) = self {
            headers.push((headers::MEDIA_RANGE, range.to_string()));
        }
    }

    fn check(&self) -> Result<(), AnswerError> {
        match self {
            Self::Now(range)
                if range.is_query() || range.ranges().iter().any(TimeRange::is_query) =>
            {
                Err(AnswerError::Missing(HeaderName::MediaRange))
            }
            _ => Ok(()),
        }
    }
}

pub(super) fn push(headers: &mut Headers, name: WireName, value: Option<impl ToString>) {
    headers.extend(value.map(|value| (name, value.to_string())));
}

pub(super) fn has_explicit_start(range: &TimeRange) -> bool {
    match range {
        TimeRange::Npt(interval) => {
            matches!(interval.start(), Some(start) if *start != NptTime::Now)
        }
        TimeRange::Smpte(range) => range.interval().start().is_some(),
        TimeRange::Clock(interval) => interval.start().is_some(),
        TimeRange::Extension(range) => range.value().is_some(),
    }
}

/// The value of a `Location`, in quotes where a parameter would begin otherwise (RFC 7826 §18).
pub(super) fn location_value(location: &Url) -> String {
    const NEED_QUOTES: [char; 2] = [',', ';'];
    let location = location.as_str();
    if location.contains(NEED_QUOTES) {
        return scan::quote(location);
    }
    location.to_owned()
}

fn explicit(range: TimeRange) -> Result<TimeRange, AnswerError> {
    if has_explicit_start(&range) {
        return Ok(range);
    }
    Err(AnswerError::ImplicitStart)
}

/// Methods in an `Allow` header (RFC 7826 §18.6).
fn allow(methods: impl IntoIterator<Item = Method>) -> Result<String, AnswerError> {
    let methods: Vec<_> = methods.into_iter().map(|m| m.to_string()).collect();
    if methods.is_empty() {
        return Err(HeaderFault::Empty.into());
    }
    Ok(methods.join(", "))
}

/// A message body and its type (RFC 7826 §9.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Body {
    pub(super) content_type: String,
    pub(super) bytes: Unprinted,
}

impl Body {
    fn new(content_type: &str, bytes: impl Into<Vec<u8>>) -> Result<Self, AnswerError> {
        const CONTENT_TYPE: &str = "Content-Type";
        let bytes = bytes.into();
        if content_type.trim().is_empty() || bytes.is_empty() {
            return Err(HeaderFault::Empty.into());
        }
        let content_type = header_value(content_type, CONTENT_TYPE);
        Ok(Self {
            content_type: content_type.map_err(|_| HeaderFault::ControlCharacter)?,
            bytes: Unprinted(bytes),
        })
    }
}

impl From<&TextParameters> for Body {
    fn from(parameters: &TextParameters) -> Self {
        Self {
            content_type: TEXT_PARAMETERS.to_owned(),
            bytes: Unprinted(parameters.to_string().into_bytes()),
        }
    }
}

/// 200 to OPTIONS about a resource (RFC 7826 §13.1).
#[derive(Debug, Clone, Default)]
pub struct OptionsAnswer {
    pub(super) allow: Option<String>,
}

impl OptionsAnswer {
    /// The resource is there, and every method of `Public` works on it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same answer for a resource that allows only `methods`.
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no method.
    pub fn with_allow(
        mut self,
        methods: impl IntoIterator<Item = Method>,
    ) -> Result<Self, AnswerError> {
        self.allow = Some(allow(methods)?);
        Ok(self)
    }
}

/// 200 to DESCRIBE, with the description as its body (RFC 7826 §13.2).
#[derive(Debug, Clone)]
pub struct DescribeAnswer {
    pub(super) body: Body,
    pub(super) content_base: Option<Veiled>,
    pub(super) allow: Option<String>,
    pub(super) validators: Validators,
}

impl DescribeAnswer {
    /// A description of the type `content_type`, such as `application/sdp`.
    ///
    /// # Errors
    /// [`AnswerError::Header`] when either is empty or the type holds a control character.
    pub fn new(content_type: &str, description: impl Into<Vec<u8>>) -> Result<Self, AnswerError> {
        Ok(Self {
            body: Body::new(content_type, description)?,
            content_base: None,
            allow: None,
            validators: Validators::new(),
        })
    }

    /// The same answer with the base of the relative URIs in the description, which is the request
    /// URI otherwise (§18.14).
    #[must_use]
    pub fn with_content_base(mut self, base: Url) -> Self {
        self.content_base = Some(Veiled(base));
        self
    }

    /// The same answer for a resource that allows only `methods` (§18.6).
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no method.
    pub fn with_allow(
        mut self,
        methods: impl IntoIterator<Item = Method>,
    ) -> Result<Self, AnswerError> {
        self.allow = Some(allow(methods)?);
        Ok(self)
    }

    /// The same answer with the version of the presentation, for `MTag` and `Last-Modified` (§18.27, §18.31).
    /// When the client has that version the engine sends 304 (Not Modified) without the description.
    #[must_use]
    pub fn with_validators(mut self, validators: Validators) -> Self {
        self.validators = validators;
        self
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(
            &mut out,
            headers::CONTENT_BASE,
            self.content_base.as_deref(),
        );
        push(&mut out, headers::ALLOW, self.allow.as_ref());
        out
    }
}

/// 200 to SETUP: `Transport`, `Accept-Ranges`, `Media-Properties`, and `Media-Range` where it is
/// mandatory (RFC 7826 §13.3). The engine adds the `Session`.
#[derive(Debug, Clone)]
pub struct SetupAnswer {
    pub(super) transport: TransportSpec,
    pub(super) accept_ranges: AcceptRanges,
    pub(super) properties: MediaProperties,
    pub(super) extent: MediaExtent,
    pub(super) aggregate: Option<Veiled>,
    pub(super) change_point: Option<(TimeRange, RtpInfo)>,
    pub(super) allow: Option<String>,
    pub(super) validators: Validators,
}

impl SetupAnswer {
    /// `transport` is one of the offers of the event, with the server's own addresses and SSRC added
    /// to it. `accept_ranges` are the time formats of the media, and `properties` those of the whole
    /// session with this stream in it.
    ///
    /// # Errors
    /// [`AnswerError::Missing`] for empty `properties`, and for [`MediaExtent::Unchanged`] with
    /// time-progressing media or an `extent` that leaves out one of the formats.
    pub fn new(
        transport: TransportSpec,
        accept_ranges: AcceptRanges,
        properties: MediaProperties,
        extent: MediaExtent,
    ) -> Result<Self, AnswerError> {
        if properties.is_query() {
            return Err(AnswerError::Missing(HeaderName::MediaProperties));
        }
        extent.check()?;
        let is_missing = properties.is_time_progressing() && extent == MediaExtent::Unchanged;
        if is_missing || !extent.covers(&accept_ranges) {
            return Err(AnswerError::Missing(HeaderName::MediaRange));
        }
        Ok(Self {
            transport,
            accept_ranges,
            properties,
            extent,
            aggregate: None,
            change_point: None,
            allow: None,
            validators: Validators::new(),
        })
    }

    /// The same answer with the aggregate control URI of the session, as the description has it.
    /// Without one the session takes this stream only, and another SETUP in it is refused with 459
    /// (RFC 7826 §13.3).
    #[must_use]
    pub fn with_aggregate(mut self, uri: Url) -> Self {
        self.aggregate = Some(Veiled(uri));
        self
    }

    /// The same answer with the point where a new transport takes over. Both headers are mandatory
    /// when the session is playing (RFC 7826 §13.3.1).
    ///
    /// # Errors
    /// [`AnswerError::ImplicitStart`], and [`AnswerError::Missing`] for an empty `rtp_info`.
    pub fn with_change_point(
        mut self,
        range: TimeRange,
        rtp_info: RtpInfo,
    ) -> Result<Self, AnswerError> {
        if rtp_info.is_query() {
            return Err(AnswerError::Missing(HeaderName::RtpInfo));
        }
        self.change_point = Some((explicit(range)?, rtp_info));
        Ok(self)
    }

    /// The same answer for a resource that allows only `methods` (§18.6).
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no method.
    pub fn with_allow(
        mut self,
        methods: impl IntoIterator<Item = Method>,
    ) -> Result<Self, AnswerError> {
        self.allow = Some(allow(methods)?);
        Ok(self)
    }

    /// The same answer with the version of the presentation, for `MTag` and `Last-Modified` (§18.27, §18.31).
    /// The same as in the description, or an `If-Match` with the tag of that fails.
    #[must_use]
    pub fn with_validators(mut self, validators: Validators) -> Self {
        self.validators = validators;
        self
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(&mut out, headers::TRANSPORT, Some(&self.transport));
        push(&mut out, headers::ACCEPT_RANGES, Some(&self.accept_ranges));
        push(&mut out, headers::MEDIA_PROPERTIES, Some(&self.properties));
        self.extent.write(&mut out);
        if let Some((range, rtp_info)) = &self.change_point {
            push(&mut out, headers::RANGE, Some(range));
            push(&mut out, headers::RTP_INFO, Some(rtp_info));
        }
        push(&mut out, headers::ALLOW, self.allow.as_ref());
        out
    }
}

/// 200 to PLAY: `Range`, `Seek-Style`, and `Media-Range` where it is mandatory (RFC 7826 §13.4).
#[derive(Debug, Clone)]
pub struct PlayAnswer {
    pub(super) range: TimeRange,
    pub(super) seek_style: SeekStyle,
    pub(super) extent: MediaExtent,
    pub(super) scale: Option<Scale>,
    pub(super) speed: Option<Speed>,
    pub(super) rtp_info: Option<RtpInfo>,
    pub(super) properties: Option<MediaProperties>,
}

impl PlayAnswer {
    /// `range` is what is delivered, from where it really starts, and `seek_style` how the start was
    /// found.
    ///
    /// # Errors
    /// [`AnswerError::ImplicitStart`], and [`AnswerError::Missing`] for an empty `extent`.
    pub fn new(
        range: TimeRange,
        seek_style: SeekStyle,
        extent: MediaExtent,
    ) -> Result<Self, AnswerError> {
        extent.check()?;
        Ok(Self {
            range: explicit(range)?,
            seek_style,
            extent,
            scale: None,
            speed: None,
            rtp_info: None,
            properties: None,
        })
    }

    /// The same answer with the scale in use, which a server that has `play.scale` must tell
    /// whenever the client asked for one (§18.46).
    #[must_use]
    pub fn with_scale(mut self, scale: Scale) -> Self {
        self.scale = Some(scale);
        self
    }

    /// The same answer with the speed in use, as for the scale (§18.50).
    #[must_use]
    pub fn with_speed(mut self, speed: Speed) -> Self {
        self.speed = Some(speed);
        self
    }

    /// The same answer with the first packet of each stream. RFC 7826 §18.45 wants it for RTP.
    #[must_use]
    pub fn with_rtp_info(mut self, rtp_info: RtpInfo) -> Self {
        self.rtp_info = Some(rtp_info);
        self
    }

    /// The same answer with the properties of the media.
    #[must_use]
    pub fn with_media_properties(mut self, properties: MediaProperties) -> Self {
        self.properties = Some(properties);
        self
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(&mut out, headers::RANGE, Some(&self.range));
        push(&mut out, headers::SEEK_STYLE, Some(&self.seek_style));
        self.extent.write(&mut out);
        push(&mut out, headers::SCALE, self.scale);
        push(&mut out, headers::SPEED, self.speed);
        push(&mut out, headers::RTP_INFO, self.rtp_info.as_ref());
        push(
            &mut out,
            headers::MEDIA_PROPERTIES,
            self.properties.as_ref(),
        );
        out
    }
}

/// 200 to PAUSE: `Range`, and `Media-Range` where it is mandatory (RFC 7826 §13.6).
#[derive(Debug, Clone)]
pub struct PauseAnswer {
    pub(super) range: TimeRange,
    pub(super) extent: MediaExtent,
}

impl PauseAnswer {
    /// `range` is what remains to be played, from the pause point.
    ///
    /// # Errors
    /// [`AnswerError::ImplicitStart`], and [`AnswerError::Missing`] for an empty `extent`.
    pub fn new(range: TimeRange, extent: MediaExtent) -> Result<Self, AnswerError> {
        extent.check()?;
        Ok(Self {
            range: explicit(range)?,
            extent,
        })
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(&mut out, headers::RANGE, Some(&self.range));
        self.extent.write(&mut out);
        out
    }
}

/// 200 to SET_PARAMETER: every parameter has its new value (RFC 7826 §13.9). When one of them cannot be
/// set, none may be, and the answer is an [`ErrorAnswer`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SetParameterAnswer(());

impl SetParameterAnswer {
    /// The answer, which has no body.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }
}

/// 200 to a GET_PARAMETER that asks for values (RFC 7826 §13.8). It has to hold every header and every
/// parameter the event names.
#[derive(Debug, Clone, Default)]
pub struct ParameterAnswer {
    pub(super) accept_ranges: Option<AcceptRanges>,
    pub(super) media_range: Option<MediaRange>,
    pub(super) properties: Option<MediaProperties>,
    pub(super) range: Option<TimeRange>,
    pub(super) rtp_info: Option<RtpInfo>,
    pub(super) scale: Option<Scale>,
    pub(super) parameters: TextParameters,
    pub(super) validators: Validators,
}

impl ParameterAnswer {
    /// An answer without values.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same answer with the version of the parameters, for `MTag` and `Last-Modified` (§18.27, §18.31).
    /// One with a tag that the client has is answered with 412 in its place.
    #[must_use]
    pub fn with_validators(mut self, validators: Validators) -> Self {
        self.validators = validators;
        self
    }

    /// The same answer with the time formats of the media.
    #[must_use]
    pub fn with_accept_ranges(mut self, accept_ranges: AcceptRanges) -> Self {
        self.accept_ranges = Some(accept_ranges);
        self
    }

    /// The same answer with the media there is now.
    #[must_use]
    pub fn with_media_range(mut self, range: MediaRange) -> Self {
        self.media_range = Some(range);
        self
    }

    /// The same answer with the properties of the media.
    #[must_use]
    pub fn with_media_properties(mut self, properties: MediaProperties) -> Self {
        self.properties = Some(properties);
        self
    }

    /// The same answer with the current playing or pause point, in the format asked for (§18.40).
    ///
    /// # Errors
    /// [`AnswerError::ImplicitStart`].
    pub fn with_range(mut self, range: TimeRange) -> Result<Self, AnswerError> {
        self.range = Some(explicit(range)?);
        Ok(self)
    }

    /// The same answer with the packets at that point, or [`RtpInfo::query`] when the session does
    /// not play (§18.45).
    #[must_use]
    pub fn with_rtp_info(mut self, rtp_info: RtpInfo) -> Self {
        self.rtp_info = Some(rtp_info);
        self
    }

    /// The same answer with the scale, which goes with a range when it is not 1 (§18.40).
    #[must_use]
    pub fn with_scale(mut self, scale: Scale) -> Self {
        self.scale = Some(scale);
        self
    }

    /// The same answer with the values of the parameters, each of which the request has named.
    #[must_use]
    pub fn with_parameters(mut self, parameters: TextParameters) -> Self {
        self.parameters = parameters;
        self
    }

    pub(super) fn check_parameters(&self, names: &[ParameterName]) -> Result<(), AnswerError> {
        let entries = self.parameters.entries().iter();
        let told: BTreeSet<_> = entries
            .filter(|entry| entry.value().is_some())
            .map(TextParameter::name)
            .collect();
        if let Some(name) = names.iter().find(|name| !told.contains(name)) {
            return Err(AnswerError::NoValue(name.clone()));
        }
        let entries = self.parameters.entries().iter();
        all_asked(entries.map(TextParameter::name), names)
    }

    pub(super) fn check(&self, queries: &[HeaderName]) -> Result<(), AnswerError> {
        let is_answered = |query: &HeaderName| match query {
            HeaderName::AcceptRanges => self.accept_ranges.is_some(),
            HeaderName::MediaRange => self.media_range.as_ref().is_some_and(|r| !r.is_query()),
            HeaderName::MediaProperties => self.properties.as_ref().is_some_and(|p| !p.is_query()),
            HeaderName::Range => self.range.is_some(),
            HeaderName::RtpInfo => self.rtp_info.is_some(),
            _ => true,
        };
        match queries.iter().find(|query| !is_answered(query)) {
            Some(query) => Err(AnswerError::Missing(*query)),
            None => Ok(()),
        }
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(
            &mut out,
            headers::ACCEPT_RANGES,
            self.accept_ranges.as_ref(),
        );
        push(&mut out, headers::MEDIA_RANGE, self.media_range.as_ref());
        push(
            &mut out,
            headers::MEDIA_PROPERTIES,
            self.properties.as_ref(),
        );
        push(&mut out, headers::RANGE, self.range.as_ref());
        push(&mut out, headers::RTP_INFO, self.rtp_info.as_ref());
        push(&mut out, headers::SCALE, self.scale);
        out
    }
}

/// Whether each of `told` is in `asked`.
fn all_asked<'n>(
    mut told: impl Iterator<Item = &'n ParameterName>,
    asked: &[ParameterName],
) -> Result<(), AnswerError> {
    let asked: BTreeSet<_> = asked.iter().collect();
    match told.find(|name| !asked.contains(name)) {
        Some(name) => Err(AnswerError::NotAsked(name.clone())),
        None => Ok(()),
    }
}

/// Where a session stands: the pause point in Ready, and what remains of the current range in Play.
/// Every refusal of a PLAY tells it (RFC 7826 §13.4.1).
#[derive(Debug, Clone)]
pub struct Position {
    pub(super) range: TimeRange,
    media_range: MediaRange,
}

impl Position {
    /// `range` starts at the position and `media_range` is the media there is.
    ///
    /// # Errors
    /// [`AnswerError::ImplicitStart`], and [`AnswerError::Missing`] for an empty `media_range`.
    pub fn new(range: TimeRange, media_range: MediaRange) -> Result<Self, AnswerError> {
        let extent = MediaExtent::Now(media_range.clone());
        extent.check()?;
        Ok(Self {
            range: explicit(range)?,
            media_range,
        })
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(&mut out, headers::RANGE, Some(&self.range));
        push(&mut out, headers::MEDIA_RANGE, Some(&self.media_range));
        out
    }
}

/// A 4xx or 5xx (RFC 7826 §17.4, §17.5).
#[derive(Debug, Clone)]
pub struct ErrorAnswer {
    pub(super) status: StatusCode,
    pub(super) fields: Headers,
    pub(super) body: Option<Body>,
    /// Those that are wrong, and then the body lists them.
    parameters: Vec<ParameterName>,
}

impl ErrorAnswer {
    fn with_header(status: StatusCode, name: WireName, value: impl ToString) -> Self {
        Self {
            status,
            fields: vec![(name, value.to_string())],
            body: None,
            parameters: Vec::new(),
        }
    }

    /// An error that needs no header of its own. The engine adds the `Allow` of a 455.
    ///
    /// # Errors
    /// [`AnswerError::Status`] for a status that is not an error, for one that needs a header and has
    /// its own constructor (405, 456, 457, 458, 551), and for one that the engine sends itself (401, 501,
    /// 505) or a server never does (407, 465, 470 to 472, 553).
    pub fn new(status: StatusCode) -> Result<Self, AnswerError> {
        let is_error = status.is_client_error() || status.is_server_error();
        let is_elsewhere = matches!(
            status,
            StatusCode::Unauthorized
                | StatusCode::MethodNotAllowed
                | StatusCode::ProxyAuthenticationRequired
                | StatusCode::HeaderFieldNotValidForResource
                | StatusCode::InvalidRange
                | StatusCode::ParameterIsReadOnly
                | StatusCode::NotificationReasonUnknown
                | StatusCode::ConnectionAuthorizationRequired
                | StatusCode::ConnectionCredentialsNotAccepted
                | StatusCode::FailureToEstablishSecureConnection
                | StatusCode::NotImplemented
                | StatusCode::RTSPVersionNotSupported
                | StatusCode::OptionNotSupported
                | StatusCode::ProxyUnavailable
        );
        if !is_error || is_elsewhere {
            return Err(AnswerError::Status(status));
        }
        Ok(Self {
            status,
            fields: Headers::new(),
            body: None,
            parameters: Vec::new(),
        })
    }

    /// 405: the resource has other methods (§17.4.6).
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no method.
    pub fn method_not_allowed(
        methods: impl IntoIterator<Item = Method>,
    ) -> Result<Self, AnswerError> {
        let allow = allow(methods)?;
        Ok(Self::with_header(
            StatusCode::MethodNotAllowed,
            headers::ALLOW,
            allow,
        ))
    }

    /// 456: the media has only `formats` for its time (§13.3, §17.4.20).
    #[must_use]
    pub fn range_format(formats: &AcceptRanges) -> Self {
        Self::with_header(
            StatusCode::HeaderFieldNotValidForResource,
            headers::ACCEPT_RANGES,
            formats,
        )
    }

    /// 457: a range outside the media (§13.4.1). For PLAY, in a [`PlayErrorAnswer`].
    ///
    /// # Errors
    /// [`AnswerError::Missing`] for an empty `media_range`.
    pub fn invalid_range(media_range: MediaRange) -> Result<Self, AnswerError> {
        let extent = MediaExtent::Now(media_range);
        extent.check()?;
        let mut answer = Self {
            status: StatusCode::InvalidRange,
            fields: Headers::new(),
            body: None,
            parameters: Vec::new(),
        };
        extent.write(&mut answer.fields);
        Ok(answer)
    }

    /// 551: features in `Require` that the server has and this resource has not (§17.5.7).
    #[must_use]
    pub fn unsupported(features: &Unsupported) -> Self {
        Self::with_header(
            StatusCode::OptionNotSupported,
            headers::UNSUPPORTED,
            features,
        )
    }

    fn with_parameters(
        status: StatusCode,
        names: impl IntoIterator<Item = ParameterName>,
    ) -> Result<Self, AnswerError> {
        let parameters: Vec<_> = names.into_iter().collect();
        if parameters.is_empty() {
            return Err(HeaderFault::Empty.into());
        }
        Ok(Self {
            status,
            fields: Headers::new(),
            body: Some((&TextParameters::queries(parameters.iter().cloned())).into()),
            parameters,
        })
    }

    /// 451: parameters of a GET_PARAMETER or SET_PARAMETER that the resource does not have (§13.8,
    /// §13.9). None of the others is read or set.
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no name.
    pub fn parameters_not_understood(
        names: impl IntoIterator<Item = ParameterName>,
    ) -> Result<Self, AnswerError> {
        Self::with_parameters(StatusCode::ParameterNotUnderstood, names)
    }

    /// 458: parameters of a SET_PARAMETER that cannot be set (§13.9). None of the others is set.
    ///
    /// # Errors
    /// [`AnswerError::Header`] for no name.
    pub fn parameters_read_only(
        names: impl IntoIterator<Item = ParameterName>,
    ) -> Result<Self, AnswerError> {
        Self::with_parameters(StatusCode::ParameterIsReadOnly, names)
    }

    /// Whether the body may answer a request that has named `asked`.
    pub(super) fn check_parameters(&self, asked: &[ParameterName]) -> Result<(), AnswerError> {
        all_asked(self.parameters.iter(), asked)?;
        let needs_names = self.status == StatusCode::ParameterNotUnderstood || self.body.is_some();
        if !asked.is_empty() && needs_names && self.parameters.is_empty() {
            return Err(AnswerError::ParameterBody);
        }
        Ok(())
    }

    /// 503 for `delay`. RFC 7826 §10.7 wants it to grow with the load, and to differ from client to
    /// client.
    #[must_use]
    pub fn unavailable(delay: DeltaSeconds) -> Self {
        Self::with_header(
            StatusCode::ServiceUnavailable,
            headers::RETRY_AFTER,
            RetryAfter::In(delay),
        )
    }

    /// The same error with a body that explains it.
    ///
    /// # Errors
    /// [`AnswerError::Header`] when either is empty or the type holds a control character.
    pub fn with_body(
        mut self,
        content_type: &str,
        body: impl Into<Vec<u8>>,
    ) -> Result<Self, AnswerError> {
        self.body = Some(Body::new(content_type, body)?);
        self.parameters.clear();
        Ok(self)
    }
}

/// A 4xx or 5xx to PLAY, which has to tell where the session stands (RFC 7826 §13.4.1).
#[derive(Debug, Clone)]
pub struct PlayErrorAnswer {
    pub(super) error: ErrorAnswer,
    pub(super) position: Position,
}

impl PlayErrorAnswer {
    /// `error`, with the position.
    #[must_use]
    pub const fn new(error: ErrorAnswer, position: Position) -> Self {
        Self { error, position }
    }
}

/// Which redirection (RFC 7826 §17.3).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Redirection {
    /// 301: for good.
    MovedPermanently,
    /// 302: for now.
    Found,
    /// 305: through the proxy that `Location` names.
    UseProxy,
}

impl Redirection {
    /// The reason phrase of RFC 7826.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::MovedPermanently => "Moved Permanently",
            Self::Found => "Found",
            Self::UseProxy => "Use Proxy",
        }
    }

    pub(super) const fn status(self) -> StatusCode {
        match self {
            Self::MovedPermanently => StatusCode::MovedPermanently,
            Self::Found => StatusCode::Found,
            Self::UseProxy => StatusCode::UseProxy,
        }
    }
}

broadcast_core::impl_spec_display!(Redirection);

/// A redirection, to any request. It ends the session of the request (RFC 7826 §17.3, App. B.4).
#[derive(Debug, Clone)]
pub struct RedirectAnswer {
    pub(super) kind: Redirection,
    location: Veiled,
    retry_after: Option<RetryAfter>,
}

impl RedirectAnswer {
    /// `location` is the resource, or the proxy.
    ///
    /// # Errors
    /// [`AnswerError::Location`] for a URI without a host, and for one without a path unless it is a
    /// proxy.
    pub fn new(kind: Redirection, location: Url) -> Result<Self, AnswerError> {
        let names_no_more_than_a_host = matches!(location.path(), "" | "/");
        if !location.has_host() || names_no_more_than_a_host && kind != Redirection::UseProxy {
            return Err(AnswerError::Location);
        }
        Ok(Self {
            kind,
            location: Veiled(location),
            retry_after: None,
        })
    }

    /// The same answer with the time to wait first.
    #[must_use]
    pub fn with_retry_after(mut self, retry_after: RetryAfter) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    pub(super) fn headers(&self) -> Headers {
        let mut out = Headers::new();
        push(
            &mut out,
            headers::LOCATION,
            Some(location_value(&self.location)),
        );
        push(&mut out, headers::RETRY_AFTER, self.retry_after);
        out
    }
}

/// Any answer. Each of the types converts into it.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum ServerAnswer {
    /// To OPTIONS.
    Options(OptionsAnswer),
    /// To DESCRIBE.
    Describe(DescribeAnswer),
    /// To SETUP.
    Setup(Box<SetupAnswer>),
    /// To PLAY.
    Play(Box<PlayAnswer>),
    /// To PAUSE.
    Pause(PauseAnswer),
    /// To GET_PARAMETER.
    Parameters(Box<ParameterAnswer>),
    /// To SET_PARAMETER.
    ParametersSet(SetParameterAnswer),
    /// An error, to anything but PLAY.
    Error(ErrorAnswer),
    /// An error to PLAY.
    PlayError(Box<PlayErrorAnswer>),
    /// The position, to a PLAY that the engine refuses.
    Position(Position),
    /// A redirection, to anything.
    Redirect(RedirectAnswer),
}

macro_rules! converts {
    ($($ty:ident => $variant:ident $(($wrap:path))?),+ $(,)?) => {
        $(impl From<$ty> for ServerAnswer {
            fn from(answer: $ty) -> Self {
                Self::$variant($($wrap)?(answer))
            }
        })+
    };
}

converts!(
    OptionsAnswer => Options,
    DescribeAnswer => Describe,
    SetupAnswer => Setup(Box::new),
    PlayAnswer => Play(Box::new),
    PauseAnswer => Pause,
    ParameterAnswer => Parameters(Box::new),
    SetParameterAnswer => ParametersSet,
    ErrorAnswer => Error,
    PlayErrorAnswer => PlayError(Box::new),
    Position => Position,
    RedirectAnswer => Redirect,
);

/// Whether two lists of formats have one in common.
pub(super) fn have_common(ours: &AcceptRanges, theirs: &AcceptRanges) -> bool {
    let theirs = theirs.formats();
    ours.formats().iter().any(|format| theirs.contains(format))
}
