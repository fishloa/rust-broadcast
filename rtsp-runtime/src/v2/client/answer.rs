//! A response with its headers read, best effort: one that is missing or cannot be used is a report,
//! never a failure.

use broadcast_core::damage::Damage;
use rtsp_types::headers::{self, HeaderName as WireName};
use rtsp_types::{Response, Version};
use url::Url;

use super::incoming::Location;
use super::read::HeaderReader;
use crate::sdp::resolve_control;
use crate::v2::parameters::is_text_parameters;
use crate::v2::value::{Unprinted, Veiled};
use crate::v2::{
    AcceptRanges, Date, HeaderLimits, HeaderName, LastModified, MediaProperties, MediaRange,
    MessageTag, ParameterError, ParameterLimits, ParsedParameters, Reading, RetryAfter, RtpInfo,
    Scale, SeekStyle, Session, Speed, Supported, TextParameters, TimeRange, TransportOffer,
    TransportSpec, Unsupported,
};
use crate::{Method, RtpInfoEntry, StatusCode};

/// `Debug` prints only how many there are: their URLs can have a query.
#[derive(Clone, PartialEq)]
struct Rtsp1Streams(Vec<RtpInfoEntry>);

impl core::fmt::Debug for Rtsp1Streams {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} streams", self.0.len())
    }
}

/// The final answer to a request (RFC 7826 §8). A header the server left out, or wrote so that it
/// cannot be used, is `None`; [`Event::Damage`](super::Event::Damage) says which it was, as far as
/// RFC 7826 wants the header there.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    status: StatusCode,
    reason: String,
    date: Option<Date>,
    mtag: Option<MessageTag>,
    last_modified: Option<LastModified>,
    location: Option<Location>,
    retry_after: Option<RetryAfter>,
    allow: Vec<Method>,
    public: Vec<Method>,
    supported: Option<Supported>,
    unsupported: Option<Unsupported>,
    transport: Option<TransportSpec>,
    accept_ranges: Option<AcceptRanges>,
    media_properties: Option<MediaProperties>,
    media_range: Option<MediaRange>,
    range: Option<TimeRange>,
    seek_style: Option<SeekStyle>,
    scale: Option<Scale>,
    speed: Option<Speed>,
    rtp_info: Option<RtpInfo>,
    rtp_info_1_0: Rtsp1Streams,
    request_uri: Veiled,
    base: Veiled,
    content_type: Option<String>,
    challenge: Option<String>,
    body: Unprinted,
}

/// What only the engine needs of a response.
pub(super) struct ReadAnswer {
    pub(super) answer: Answer,
    pub(super) session: Option<Session>,
    pub(super) closes: bool,
    pub(super) reports: Vec<Damage>,
}

impl Answer {
    /// `offer` is that of the SETUP this answers.
    pub(super) fn read(
        response: Response<Vec<u8>>,
        status: StatusCode,
        method: &Method,
        request_uri: &Url,
        offer: Option<&TransportOffer>,
        limits: &HeaderLimits,
    ) -> ReadAnswer {
        let mut reader = HeaderReader::new(response.as_ref(), limits);
        let success = status.is_success();
        let described = success && *method == Method::Describe;
        let base = if described {
            reader.base(request_uri)
        } else {
            request_uri.clone()
        };
        let session = reader.value(HeaderName::Session, Session::parse);
        let closes = reader.closes();
        let rtp_info_1_0 = reader
            .text(&headers::RTP_INFO)
            .filter(|text| text.len() <= limits.max_value_bytes)
            .filter(|text| RtpInfo::parse(*text, limits, Reading::BestEffort).is_err())
            .map(|text| {
                let response = Response::builder(Version::V1_0, rtsp_types::StatusCode::Ok)
                    .header(headers::RTP_INFO, text)
                    .build(Vec::new());
                RtpInfoEntry::read(&response)
            })
            .filter(|entries| entries.len() <= limits.max_list_items)
            .unwrap_or_default();
        let answer = Answer {
            status,
            reason: response.reason_phrase().to_owned(),
            date: reader.value(HeaderName::Date, Date::parse),
            mtag: reader.value(HeaderName::MTag, MessageTag::parse),
            last_modified: reader.value(HeaderName::LastModified, LastModified::parse),
            location: reader
                .uri(&headers::LOCATION, "Location", request_uri)
                .map(Location::new),
            retry_after: reader.value(HeaderName::RetryAfter, RetryAfter::parse),
            allow: reader.methods(&headers::ALLOW),
            public: reader.methods(&headers::PUBLIC),
            supported: reader.value(HeaderName::Supported, Supported::parse),
            unsupported: reader.value(HeaderName::Unsupported, Unsupported::parse),
            transport: match offer {
                Some(offer) if success => reader.transport(offer),
                _ => None,
            },
            accept_ranges: reader.value(HeaderName::AcceptRanges, AcceptRanges::parse),
            media_properties: reader.value(HeaderName::MediaProperties, MediaProperties::parse),
            media_range: reader.value(HeaderName::MediaRange, MediaRange::parse),
            range: reader.value(HeaderName::Range, TimeRange::parse),
            seek_style: reader.value(HeaderName::SeekStyle, SeekStyle::parse),
            scale: reader.value(HeaderName::Scale, Scale::parse),
            speed: reader.value(HeaderName::Speed, Speed::parse),
            rtp_info: match rtp_info_1_0[..] {
                [] => reader.value(HeaderName::RtpInfo, RtpInfo::parse),
                _ => None,
            },
            rtp_info_1_0: Rtsp1Streams(rtp_info_1_0),
            request_uri: Veiled(request_uri.clone()),
            base: Veiled(base),
            content_type: reader.text(&headers::CONTENT_TYPE).map(str::to_owned),
            challenge: reader
                .text(&headers::WWW_AUTHENTICATE)
                .filter(|_| status == StatusCode::Unauthorized)
                .map(str::to_owned),
            body: Unprinted::default(),
        };
        answer.report_missing(method, &mut reader);
        let reports = reader.into_reports();
        ReadAnswer {
            answer: Answer {
                body: Unprinted(response.into_body()),
                ..answer
            },
            session,
            closes,
            reports,
        }
    }

    /// The headers RFC 7826 makes mandatory for this answer. One that is there and broken has a
    /// report already. `Session` and `Transport` are looked at where they are used.
    fn report_missing(&self, method: &Method, reader: &mut HeaderReader<'_>) {
        let success = self.status.is_success();
        let mut need = |header: WireName, name| reader.need(&header, name);
        if self.is_redirect() {
            need(headers::LOCATION, "Location");
        }
        match (method, self.status) {
            (_, StatusCode::MethodNotAllowed | StatusCode::MethodNotValidInThisState) => {
                need(headers::ALLOW, "Allow");
            }
            (_, StatusCode::OptionNotSupported) => need(headers::UNSUPPORTED, "Unsupported"),
            (Method::Options, _) if success => need(headers::PUBLIC, "Public"),
            (Method::Setup, _) if success => {
                need(headers::ACCEPT_RANGES, "Accept-Ranges");
                need(headers::MEDIA_PROPERTIES, "Media-Properties");
            }
            (Method::Play, _) if success => {
                need(headers::RANGE, "Range");
                need(headers::SEEK_STYLE, "Seek-Style");
            }
            (Method::Pause, _) if success => need(headers::RANGE, "Range"),
            _ => {}
        }
        let progressing = self
            .media_properties
            .as_ref()
            .is_some_and(MediaProperties::is_time_progressing);
        if progressing && success {
            need(headers::MEDIA_RANGE, "Media-Range");
        }
    }

    /// Whether the status sends the client elsewhere: every 3xx but 304 (RFC 7826 §17.3).
    #[must_use]
    pub fn is_redirect(&self) -> bool {
        self.status.is_redirection() && self.status != StatusCode::NotModified
    }

    /// The status.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// The reason phrase, for a person.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// When the server sent it.
    #[must_use]
    pub const fn date(&self) -> Option<Date> {
        self.date
    }

    /// The version of the presentation, for
    /// [`DescribeRequest::with_if_none_match`](super::DescribeRequest::with_if_none_match) and
    /// [`SetupRequest::with_if_match`](super::SetupRequest::with_if_match) (RFC 7826 §18.31).
    #[must_use]
    pub const fn mtag(&self) -> Option<&MessageTag> {
        self.mtag.as_ref()
    }

    /// When the description or the media changed last (RFC 7826 §18.27).
    #[must_use]
    pub fn last_modified(&self) -> Option<Date> {
        self.last_modified.map(LastModified::date)
    }

    /// Where a redirection leads. A [`Client`](super::Client) talks to one server and does not follow
    /// it: make a new client for another one, and decide whether that server may have the credentials.
    #[must_use]
    pub const fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// How long the server asks not to be sent the request again. A client has to honour it
    /// (RFC 7826 §17.5.4).
    #[must_use]
    pub const fn retry_after(&self) -> Option<RetryAfter> {
        self.retry_after
    }

    /// The methods the resource allows (`Allow`).
    #[must_use]
    pub fn allow(&self) -> &[Method] {
        &self.allow
    }

    /// The methods the server has (`Public`).
    #[must_use]
    pub fn public(&self) -> &[Method] {
        &self.public
    }

    /// The features the server has.
    #[must_use]
    pub const fn supported(&self) -> Option<&Supported> {
        self.supported.as_ref()
    }

    /// The required features the server lacks.
    #[must_use]
    pub const fn unsupported(&self) -> Option<&Unsupported> {
        self.unsupported.as_ref()
    }

    /// The transport of a stream that was set up. `None` after a successful SETUP means that its
    /// media cannot be received: the header is missing, names a transport that was not offered, or
    /// has a parameter this crate does not know, for which RFC 7826 §18.54 has the specification
    /// ignored. The stream is part of the session all the same, until it is torn down.
    #[must_use]
    pub const fn transport(&self) -> Option<&TransportSpec> {
        self.transport.as_ref()
    }

    /// The time formats the resource understands.
    #[must_use]
    pub const fn accept_ranges(&self) -> Option<&AcceptRanges> {
        self.accept_ranges.as_ref()
    }

    /// What kind of media it is.
    #[must_use]
    pub const fn media_properties(&self) -> Option<&MediaProperties> {
        self.media_properties.as_ref()
    }

    /// What there is of the media.
    #[must_use]
    pub const fn media_range(&self) -> Option<&MediaRange> {
        self.media_range.as_ref()
    }

    /// What is played, or what remains after a PAUSE.
    #[must_use]
    pub const fn range(&self) -> Option<&TimeRange> {
        self.range.as_ref()
    }

    /// The policy the start point was chosen by.
    #[must_use]
    pub const fn seek_style(&self) -> Option<&SeekStyle> {
        self.seek_style.as_ref()
    }

    /// The playback rate.
    #[must_use]
    pub const fn scale(&self) -> Option<Scale> {
        self.scale
    }

    /// The delivery speed.
    #[must_use]
    pub const fn speed(&self) -> Option<Speed> {
        self.speed
    }

    /// Where each RTP stream starts. Its SSRCs need not be those of the SETUP answers.
    /// [`StreamInfo::resolve`](crate::v2::StreamInfo::resolve) takes [`Self::request_uri`].
    #[must_use]
    pub const fn rtp_info(&self) -> Option<&RtpInfo> {
        self.rtp_info.as_ref()
    }

    /// The same in the form of RFC 2326 §12.33, which GStreamer's server writes in 2.0 too. Empty when
    /// [`rtp_info`](Self::rtp_info) could be read.
    #[must_use]
    pub fn rtp_info_1_0(&self) -> &[RtpInfoEntry] {
        &self.rtp_info_1_0.0
    }

    /// The URI of the request.
    #[must_use]
    pub const fn request_uri(&self) -> &Url {
        &self.request_uri.0
    }

    /// The request URI of the part of a described presentation that `control` names: the value of an
    /// `a=control` attribute, or `None` when there is no such attribute (RFC 7826 App. D.1.1). `None`
    /// for a URI on another server, which needs another client.
    #[must_use]
    pub fn control_uri(&self, control: Option<&str>) -> Option<Url> {
        let uri = resolve_control(&self.request_uri, &self.base, control.map(str::trim))?;
        Url::parse(&uri).ok()
    }

    /// The `WWW-Authenticate` line of a 401, as written: what an answer to it is built from.
    #[must_use]
    pub fn www_authenticate(&self) -> Option<&str> {
        self.challenge.as_deref()
    }

    /// The format of the body, as written.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The parameters in the body: the values asked for, or after a 451 or 458 the ones that are wrong
    /// (RFC 7826 §13.8, §13.9). `None` for a body in another format, and for none.
    ///
    /// They are read best effort: [`ParsedParameters::reports`] says what was left out.
    ///
    /// # Errors
    /// [`ParameterError::Limit`] over one of `limits`.
    pub fn parameters(
        &self,
        limits: &ParameterLimits,
    ) -> Option<Result<ParsedParameters, ParameterError>> {
        let is_known = self.content_type().is_some_and(is_text_parameters);
        let body = Some(&*self.body.0).filter(|body| is_known && !body.is_empty())?;
        Some(TextParameters::parse(body, limits, Reading::BestEffort))
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body.0
    }
}
