//! A response with its headers read, best effort: one that is missing or cannot be used is a report,
//! never a failure.

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, WireError};
use rtsp_types::Response;
use rtsp_types::headers::{self, HeaderName as WireName};
use url::Url;

use super::request::wire_name;
use crate::lex::LIST_SEP;
use crate::lex::scan;
use crate::play::on_connected_authority;
use crate::sdp::{resolve_control, same_authority};
use crate::v2::{
    AcceptRanges, Connection, Date, HeaderError, HeaderFault, HeaderLimits, HeaderName,
    MediaProperties, MediaRange, Parsed, Reading, RetryAfter, RtpInfo, Scale, SeekStyle, Session,
    Speed, Supported, TimeRange, TransportAnswer, TransportOffer, TransportSpec, Unsupported,
};
use crate::{Method, StatusCode};

const NOT_USED: &str = "header";

/// The final answer to a request (RFC 7826 §8). A header the server left out, or wrote so that it
/// cannot be used, is `None`; [`Event::Damage`](super::Event::Damage) says which it was, as far as
/// RFC 7826 wants the header there.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    status: StatusCode,
    reason: String,
    date: Option<Date>,
    location: Option<Url>,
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
    request_uri: Url,
    base: Url,
    content_type: Option<String>,
    body: Vec<u8>,
}

/// What only the engine needs of a response.
pub(super) struct ReadAnswer {
    pub(super) answer: Answer,
    pub(super) session: Option<Session>,
    pub(super) closes: bool,
    pub(super) reports: Vec<Damage>,
}

struct HeaderReader<'r> {
    response: &'r Response<Vec<u8>>,
    limits: &'r HeaderLimits,
    reports: Vec<Damage>,
}

fn dropped(header: &'static str, why: &'static str, severity: Severity) -> Damage {
    Damage::new(DamageKind::MetadataSkipped, severity, header)
        .with_cause(WireError::InvalidField(InvalidField::new(NOT_USED, why)))
}

impl HeaderReader<'_> {
    fn text(&self, name: &WireName) -> Option<&str> {
        self.response.header(name).map(|value| value.as_str())
    }

    fn typed<T>(
        &mut self,
        header: HeaderName,
        parse: impl FnOnce(String, &HeaderLimits, Reading) -> Result<Parsed<T>, HeaderError>,
    ) -> Option<Parsed<T>> {
        let text = self.text(&wire_name(header)?)?.to_owned();
        match parse(text, self.limits, Reading::BestEffort) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                let earlier = error.reports();
                let is_told = earlier.iter().any(|report| {
                    report.fault() == error.fault() && report.element() == error.element()
                });
                self.reports
                    .extend(earlier.iter().cloned().map(Damage::from));
                if !is_told {
                    self.reports.push(error.into());
                }
                None
            }
        }
    }

    fn value<T>(
        &mut self,
        header: HeaderName,
        parse: impl FnOnce(String, &HeaderLimits, Reading) -> Result<Parsed<T>, HeaderError>,
    ) -> Option<T> {
        let (value, reports) = self.typed(header, parse)?.into_parts();
        self.reports.extend(reports.into_iter().map(Damage::from));
        Some(value)
    }

    fn missing(&mut self, header: &'static str) {
        self.reports
            .push(dropped(header, "missing", Severity::Informational));
    }

    /// `Public` and `Allow` (RFC 7826 §18.6, §18.39).
    fn methods(&mut self, name: &WireName) -> Vec<Method> {
        let Some(text) = self.text(name) else {
            return Vec::new();
        };
        let listed = scan::split_list(text, LIST_SEP);
        if listed.len() > self.limits.max_list_items {
            let what = if *name == headers::ALLOW {
                "Allow"
            } else {
                "Public"
            };
            self.reports
                .push(dropped(what, "too many methods", Severity::Degraded));
            return Vec::new();
        }
        listed
            .into_iter()
            .filter_map(|method| Method::try_from(method).ok())
            .collect()
    }

    /// The specification in use, or `None` with a report when the stream cannot be received.
    ///
    /// §18.54 has every parameter of a specification understood, or the specification ignored. That
    /// holds here too, although an answer has no other one to fall back on: what an unknown
    /// parameter changes about the transport is exactly what the client does not know. A known
    /// parameter that is broken is another matter, since its absence is defined: it is left out.
    fn transport(&mut self, offer: &TransportOffer) -> Option<TransportSpec> {
        const HEADER: &str = HeaderName::Transport.name();
        let lost = |cause| {
            let lost = Damage::new(DamageKind::TrackDropped, Severity::Degraded, HEADER);
            match cause {
                Some(cause) => lost.with_cause(cause),
                None => lost,
            }
        };
        let Some(parsed) = self.typed(HeaderName::Transport, TransportAnswer::parse) else {
            self.reports.push(lost(None));
            return None;
        };
        let (answer, reports) = parsed.into_parts();
        let mut unknown = None;
        for report in reports {
            let is_unknown = matches!(report.fault(), HeaderFault::NotUnderstood(_));
            let report = Damage::from(report);
            if is_unknown {
                unknown = unknown.or(Some(lost(report.cause())));
            } else {
                self.reports.push(report);
            }
        }
        if let Some(unknown) = unknown {
            self.reports.push(unknown);
            return None;
        }
        let spec = answer.spec();
        let offered = offer.understood().any(|offered| {
            offered.route().name() == spec.route().name() && offered.delivery() == spec.delivery()
        });
        if !offered {
            let cause = InvalidField::new(HEADER, "not one of the offered transports");
            self.reports
                .push(lost(Some(WireError::InvalidField(cause))));
            return None;
        }
        Some(spec.clone())
    }

    /// The absolute URI of a header that holds one. The value is not repeated in the report.
    fn uri(&mut self, name: &WireName, what: &'static str, request_uri: &Url) -> Option<Url> {
        let uri = request_uri.join(self.text(name)?.trim());
        if uri.is_err() {
            self.reports
                .push(dropped(what, "not a URI", Severity::Degraded));
        }
        uri.ok()
    }

    /// The base of the control URIs of a description (RFC 7826 App. D.1.1). A base on another server,
    /// as one behind address translation announces, gives its path only.
    fn base(&mut self, request_uri: &Url) -> Url {
        const FIELDS: [(WireName, &str); 2] = [
            (headers::CONTENT_BASE, "Content-Base"),
            (headers::CONTENT_LOCATION, "Content-Location"),
        ];
        for (name, what) in FIELDS {
            let Some(base) = self.uri(&name, what, request_uri) else {
                continue;
            };
            if same_authority(&base, request_uri) {
                return base;
            }
            self.reports.push(dropped(
                what,
                "names another server",
                Severity::Informational,
            ));
            return on_connected_authority(request_uri, &base);
        }
        request_uri.clone()
    }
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
        let mut reader = HeaderReader {
            response: &response,
            limits,
            reports: Vec::new(),
        };
        let success = status.is_success();
        let described = success && *method == Method::Describe;
        let base = if described {
            reader.base(request_uri)
        } else {
            request_uri.clone()
        };
        let session = match method {
            Method::Describe => None,
            _ => reader.value(HeaderName::Session, Session::parse),
        };
        let closes = reader
            .value(HeaderName::Connection, Connection::parse)
            .is_some_and(|connection| connection.closes());
        let answer = Answer {
            status,
            reason: response.reason_phrase().to_owned(),
            date: reader.value(HeaderName::Date, Date::parse),
            location: reader.uri(&headers::LOCATION, "Location", request_uri),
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
            rtp_info: reader.value(HeaderName::RtpInfo, RtpInfo::parse),
            request_uri: request_uri.clone(),
            base,
            content_type: reader.text(&headers::CONTENT_TYPE).map(str::to_owned),
            body: Vec::new(),
        };
        answer.report_missing(method, &mut reader);
        let reports = reader.reports;
        ReadAnswer {
            answer: Answer {
                body: response.into_body(),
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
        let mut need = |header: WireName, name: &'static str| {
            if reader.response.header(&header).is_none() {
                reader.missing(name);
            }
        };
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

    /// Where a redirection leads. A [`Client`](super::Client) talks to one server and does not follow
    /// it: make a new client for another one, and decide whether that server may have the credentials.
    #[must_use]
    pub const fn location(&self) -> Option<&Url> {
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

    /// The URI of the request.
    #[must_use]
    pub const fn request_uri(&self) -> &Url {
        &self.request_uri
    }

    /// The request URI of the part of a described presentation that `control` names: the value of an
    /// `a=control` attribute, or `None` when there is no such attribute (RFC 7826 App. D.1.1). `None`
    /// for a URI on another server, which needs another client.
    #[must_use]
    pub fn control_uri(&self, control: Option<&str>) -> Option<Url> {
        let uri = resolve_control(&self.request_uri, &self.base, control.map(str::trim))?;
        Url::parse(&uri).ok()
    }

    /// The format of the body, as written.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}
