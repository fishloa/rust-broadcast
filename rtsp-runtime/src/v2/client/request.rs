//! The parts of a request the caller chooses.

use rtsp_types::headers::{self, HeaderName as WireName};

use super::event::ClientError;
use crate::error::header_value;
use crate::v2::parameters::TEXT_PARAMETERS;
use crate::v2::value::Unprinted;
use crate::v2::{
    AcceptRanges, Date, HeaderFault, HeaderName, IfMatch, IfNoneMatch, MessageTag, ParameterName,
    Require, Scale, SeekStyle, Speed, TextParameters, TimeRange, TransportOffer,
};

pub(super) type Headers = Vec<(WireName, String)>;

fn push(headers: &mut Headers, name: WireName, value: Option<impl ToString>) {
    headers.extend(value.map(|value| (name, value.to_string())));
}

/// A DESCRIBE (RFC 7826 §13.2).
#[derive(Debug, Clone, Default)]
pub struct DescribeRequest {
    accept: Option<String>,
    require: Option<Require>,
    if_none_match: Option<IfNoneMatch>,
    if_modified_since: Option<Date>,
}

impl DescribeRequest {
    /// A request without an `Accept` header.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same request with an `Accept` header, such as `application/sdp`.
    ///
    /// # Errors
    /// [`ClientError::Engine`] when `media_types` holds a control character.
    pub fn with_accept(mut self, media_types: &str) -> Result<Self, ClientError> {
        self.accept = Some(header_value(media_types, "Accept")?);
        Ok(self)
    }

    /// The same request with features the server must have.
    #[must_use]
    pub fn with_require(mut self, require: Require) -> Self {
        self.require = Some(require);
        self
    }

    /// The same request, to be answered with 304 (Not Modified) if the server still has one of these
    /// versions (RFC 7826 §18.26), such as the [`Answer::mtag`](super::Answer::mtag) of a former answer.
    #[must_use]
    pub fn with_if_none_match(mut self, known: IfNoneMatch) -> Self {
        self.if_none_match = Some(known);
        self
    }

    /// The same request, to be answered with 304 (Not Modified) if nothing has changed after `date`
    /// (RFC 7826 §18.25): the [`Answer::last_modified`](super::Answer::last_modified) of a former answer.
    #[must_use]
    pub const fn with_if_modified_since(mut self, date: Date) -> Self {
        self.if_modified_since = Some(date);
        self
    }

    pub(super) fn into_headers(self) -> Headers {
        let mut headers = Headers::new();
        push(&mut headers, headers::ACCEPT, self.accept);
        push(&mut headers, headers::REQUIRE, self.require);
        push(&mut headers, headers::IF_NONE_MATCH, self.if_none_match);
        push(
            &mut headers,
            headers::IF_MODIFIED_SINCE,
            self.if_modified_since,
        );
        headers
    }
}

/// Which versions of the presentation a SETUP is for. RFC 7826 §18.26 allows one of the two only.
#[derive(Debug, Clone)]
enum Versions {
    Only(IfMatch),
    Not(IfNoneMatch),
}

/// §16.1.3: weak tags are for DESCRIBE only.
fn check_strong(tags: Option<&[MessageTag]>) -> Result<(), HeaderFault> {
    if tags.into_iter().flatten().any(MessageTag::is_weak) {
        return Err(HeaderFault::OutOfRange("weak"));
    }
    Ok(())
}

/// A SETUP (RFC 7826 §13.3): the transports the client can use and the time formats it understands,
/// both mandatory.
#[derive(Debug, Clone)]
pub struct SetupRequest {
    transport: TransportOffer,
    accept_ranges: AcceptRanges,
    require: Option<Require>,
    versions: Option<Versions>,
    if_modified_since: Option<Date>,
}

impl SetupRequest {
    /// A request with the two mandatory headers.
    #[must_use]
    pub const fn new(transport: TransportOffer, accept_ranges: AcceptRanges) -> Self {
        Self {
            transport,
            accept_ranges,
            require: None,
            versions: None,
            if_modified_since: None,
        }
    }

    /// The same request with features the server must have.
    #[must_use]
    pub fn with_require(mut self, require: Require) -> Self {
        self.require = Some(require);
        self
    }

    /// The same request, to be refused with 412 (Precondition Failed) unless the presentation is still
    /// one of these versions (RFC 7826 §18.24): the [`Answer::mtag`](super::Answer::mtag) or the
    /// `a=mtag` that came with the description. It takes the place of an `If-None-Match`.
    ///
    /// # Errors
    /// [`ClientError::Header`] for a weak tag (§16.1.3).
    pub fn with_if_match(mut self, wanted: IfMatch) -> Result<Self, ClientError> {
        check_strong(wanted.tags())?;
        self.versions = Some(Versions::Only(wanted));
        Ok(self)
    }

    /// The same request, to be refused with 412 (Precondition Failed) if the presentation is one of these
    /// versions (RFC 7826 §18.26). It takes the place of an `If-Match`.
    ///
    /// # Errors
    /// [`ClientError::Header`] for a weak tag (§16.1.3).
    pub fn with_if_none_match(mut self, known: IfNoneMatch) -> Result<Self, ClientError> {
        check_strong(known.tags())?;
        self.versions = Some(Versions::Not(known));
        Ok(self)
    }

    /// The same request, to be answered with 304 (Not Modified) if nothing has changed after `date`
    /// (RFC 7826 §18.25): the [`Answer::last_modified`](super::Answer::last_modified) of a former answer.
    #[must_use]
    pub const fn with_if_modified_since(mut self, date: Date) -> Self {
        self.if_modified_since = Some(date);
        self
    }

    pub(super) fn into_parts(self) -> (TransportOffer, Headers) {
        let mut headers = Headers::new();
        push(&mut headers, headers::TRANSPORT, Some(&self.transport));
        push(
            &mut headers,
            headers::ACCEPT_RANGES,
            Some(self.accept_ranges),
        );
        push(&mut headers, headers::REQUIRE, self.require);
        match self.versions {
            Some(Versions::Only(wanted)) => {
                push(&mut headers, headers::IF_MATCH, Some(wanted));
            }
            Some(Versions::Not(known)) => {
                push(&mut headers, headers::IF_NONE_MATCH, Some(known));
            }
            None => {}
        }
        push(
            &mut headers,
            headers::IF_MODIFIED_SINCE,
            self.if_modified_since,
        );
        (self.transport, headers)
    }
}

/// A PLAY (RFC 7826 §13.4). Without a range the server continues from the pause point, which is the
/// beginning at first.
#[derive(Debug, Clone, Default)]
pub struct PlayRequest {
    range: Option<TimeRange>,
    seek_style: Option<SeekStyle>,
    scale: Option<Scale>,
    speed: Option<Speed>,
    require: Option<Require>,
}

impl PlayRequest {
    /// A request without a range.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same request for `range`.
    #[must_use]
    pub fn with_range(mut self, range: TimeRange) -> Self {
        self.range = Some(range);
        self
    }

    /// The same request with a policy for the start point.
    #[must_use]
    pub fn with_seek_style(mut self, seek_style: SeekStyle) -> Self {
        self.seek_style = Some(seek_style);
        self
    }

    /// The same request at another playback rate.
    #[must_use]
    pub fn with_scale(mut self, scale: Scale) -> Self {
        self.scale = Some(scale);
        self
    }

    /// The same request at another delivery speed.
    #[must_use]
    pub fn with_speed(mut self, speed: Speed) -> Self {
        self.speed = Some(speed);
        self
    }

    /// The same request with features the server must have.
    #[must_use]
    pub fn with_require(mut self, require: Require) -> Self {
        self.require = Some(require);
        self
    }

    pub(super) fn into_headers(self) -> Headers {
        let mut headers = Headers::new();
        push(&mut headers, headers::RANGE, self.range);
        push(&mut headers, headers::SEEK_STYLE, self.seek_style);
        push(&mut headers, headers::SCALE, self.scale);
        push(&mut headers, headers::SPEED, self.speed);
        push(&mut headers, headers::REQUIRE, self.require);
        headers
    }
}

/// The headers and body of a SET_PARAMETER or GET_PARAMETER (RFC 7826 §13.8, §13.9).
#[derive(Debug, Clone, Default)]
pub struct ParameterRequest {
    queries: Vec<HeaderName>,
    content_type: Option<String>,
    body: Unprinted,
}

impl ParameterRequest {
    /// A request without parameters, which only shows that the client is alive.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same request with a body in the format `content_type`, such as `text/parameters`.
    ///
    /// # Errors
    /// [`ClientError::Engine`] when `content_type` holds a control character.
    pub fn with_body(
        mut self,
        content_type: &str,
        body: impl Into<Vec<u8>>,
    ) -> Result<Self, ClientError> {
        self.content_type = Some(header_value(content_type, "Content-Type")?);
        self.body = Unprinted(body.into());
        Ok(self)
    }

    /// The same request asking for the values of `names`, in a body of `text/parameters` (RFC 7826
    /// §13.8). A server that does not know one of them answers 451 with the ones it does not know.
    /// [`Answer::parameters`](super::Answer::parameters) reads either.
    #[must_use]
    pub fn with_names(self, names: impl IntoIterator<Item = ParameterName>) -> Self {
        self.with_parameters(&TextParameters::queries(names))
    }

    /// The same request with `parameters` as its body, in `text/parameters`: the values to set (RFC 7826
    /// §13.9, which recommends one for a request, since the server sets all or none).
    #[must_use]
    pub fn with_parameters(mut self, parameters: &TextParameters) -> Self {
        self.content_type = Some(TEXT_PARAMETERS.to_owned());
        self.body = Unprinted(parameters.to_string().into_bytes());
        self
    }

    /// The same request asking for the value of a header, by sending it empty.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] for a header that §13.8 does not list for this use.
    pub fn with_query(mut self, header: HeaderName) -> Result<Self, HeaderFault> {
        match header {
            HeaderName::AcceptRanges
            | HeaderName::MediaRange
            | HeaderName::MediaProperties
            | HeaderName::Range
            | HeaderName::RtpInfo => self.queries.push(header),
            _ => return Err(HeaderFault::Conflict("parameter header")),
        }
        Ok(self)
    }

    pub(super) fn into_parts(self) -> (Headers, Vec<u8>) {
        let mut headers = Headers::new();
        for query in self.queries {
            headers.extend(wire_name(query).map(|name| (name, String::new())));
        }
        if !self.body.0.is_empty() {
            push(&mut headers, headers::CONTENT_TYPE, self.content_type);
        }
        (headers, self.body.0)
    }
}

pub(super) fn wire_name(header: HeaderName) -> Option<WireName> {
    WireName::from_static_str(header.name()).ok()
}
