//! RTSP response status codes (RFC 2326 §7.1.1, §11) as this crate's own type.
//!
//! Converted to and from the codec's type inside the crate only.

use core::fmt;

const FIRST_CODE: u16 = 100;
const LAST_CODE: u16 = 999;
const INFORMATIONAL: core::ops::Range<u16> = 100..200;
const SUCCESS: core::ops::Range<u16> = 200..300;
const REDIRECTION: core::ops::Range<u16> = 300..400;
const CLIENT_ERROR: core::ops::Range<u16> = 400..500;
const SERVER_ERROR: core::ops::Range<u16> = 500..600;

/// An RTSP response status code.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusCode {
    /// 100 Continue
    Continue,
    /// 200 OK
    Ok,
    /// 201 Created
    Created,
    /// 250 Low on Storage Space
    LowOnStorageSpace,
    /// 300 Multiple Choices
    MultipleChoices,
    /// 301 Moved Permanently
    MovedPermanently,
    /// 302 Found
    Found,
    /// 303 See Other
    SeeOther,
    /// 304 Not Modified
    NotModified,
    /// 305 Use Proxy
    UseProxy,
    /// 400 Bad Request
    BadRequest,
    /// 401 Unauthorized
    Unauthorized,
    /// 402 Payment Required
    PaymentRequired,
    /// 403 Forbidden
    Forbidden,
    /// 404 Not Found
    NotFound,
    /// 405 Method Not Allowed
    MethodNotAllowed,
    /// 406 Not Acceptable
    NotAcceptable,
    /// 407 Proxy Authentication Required
    ProxyAuthenticationRequired,
    /// 408 Request Timeout
    RequestTimeout,
    /// 410 Gone
    Gone,
    /// 411 Length Required
    LengthRequired,
    /// 412 Precondition Failed
    PreconditionFailed,
    /// 413 Request Message Body Too Large
    RequestMessageBodyTooLarge,
    /// 414 Request-URI Too Long
    RequestURITooLong,
    /// 415 Unsupported Media Type
    UnsupportedMediaType,
    /// 451 Parameter Not Understood
    ParameterNotUnderstood,
    /// 452 Reserved
    Reserved,
    /// 453 Not Enough Bandwidth
    NotEnoughBandwidth,
    /// 454 Session Not Found
    SessionNotFound,
    /// 455 Method Not Valid in This State
    MethodNotValidInThisState,
    /// 456 Header Field Not Valid for Resource
    HeaderFieldNotValidForResource,
    /// 457 Invalid Range
    InvalidRange,
    /// 458 Parameter Is Read-Only
    ParameterIsReadOnly,
    /// 459 Aggregate Operation Not Allowed
    AggregateOperationNotAllowed,
    /// 460 Only Aggregate Operation Allowed
    OnlyAggregateOperationAllowed,
    /// 461 Unsupported Transport
    UnsupportedTransport,
    /// 462 Destination Unreachable
    DestinationUnreachable,
    /// 463 Destination Prohibited
    DestinationProhibited,
    /// 464 Data Transport Not Ready Yet
    DataTransportNotReadyYet,
    /// 465 Notification Reason Unknown
    NotificationReasonUnknown,
    /// 466 Key Management Error
    KeyManagementError,
    /// 470 Connection Authorization Required
    ConnectionAuthorizationRequired,
    /// 471 Connection Credentials Not Accepted
    ConnectionCredentialsNotAccepted,
    /// 472 Failure to Establish Secure Connection
    FailureToEstablishSecureConnection,
    /// 500 Internal Server Error
    InternalServerError,
    /// 501 Not Implemented
    NotImplemented,
    /// 502 Bad Gateway
    BadGateway,
    /// 503 Service Unavailable
    ServiceUnavailable,
    /// 504 Gateway Timeout
    GatewayTimeout,
    /// 505 RTSP Version Not Supported
    RTSPVersionNotSupported,
    /// 551 Option Not Supported
    OptionNotSupported,
    /// 553 Proxy Unavailable
    ProxyUnavailable,
    /// A status code outside the RFC 2326 table.
    /// A three-digit code outside the lists above (RFC 2326 §7.1.1 `Status-Code`): built only by
    /// [`StatusCode::from_code`], so it never holds a named code and always renders three digits.
    Extension(ExtensionStatus),
}

/// A status code in `100..=999` that this crate does not name; built only by
/// [`StatusCode::from_code`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExtensionStatus(u16);

impl ExtensionStatus {
    /// The code.
    #[must_use]
    pub const fn code(self) -> u16 {
        self.0
    }
}

/// A number that is not a three-digit RFC 2326 status code (`100..=999`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidStatusCode(u16);

impl InvalidStatusCode {
    /// Build the rejection for a number outside `100..=999`.
    #[must_use]
    pub const fn new(code: u16) -> Self {
        Self(code)
    }

    /// The rejected number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl fmt::Display for InvalidStatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not a three-digit status code", self.get())
    }
}

impl core::error::Error for InvalidStatusCode {}

impl StatusCode {
    /// The numeric status code.
    pub fn code(self) -> u16 {
        match self {
            Self::Continue => 100,
            Self::Ok => 200,
            Self::Created => 201,
            Self::LowOnStorageSpace => 250,
            Self::MultipleChoices => 300,
            Self::MovedPermanently => 301,
            Self::Found => 302,
            Self::SeeOther => 303,
            Self::NotModified => 304,
            Self::UseProxy => 305,
            Self::BadRequest => 400,
            Self::Unauthorized => 401,
            Self::PaymentRequired => 402,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::NotAcceptable => 406,
            Self::ProxyAuthenticationRequired => 407,
            Self::RequestTimeout => 408,
            Self::Gone => 410,
            Self::LengthRequired => 411,
            Self::PreconditionFailed => 412,
            Self::RequestMessageBodyTooLarge => 413,
            Self::RequestURITooLong => 414,
            Self::UnsupportedMediaType => 415,
            Self::ParameterNotUnderstood => 451,
            Self::Reserved => 452,
            Self::NotEnoughBandwidth => 453,
            Self::SessionNotFound => 454,
            Self::MethodNotValidInThisState => 455,
            Self::HeaderFieldNotValidForResource => 456,
            Self::InvalidRange => 457,
            Self::ParameterIsReadOnly => 458,
            Self::AggregateOperationNotAllowed => 459,
            Self::OnlyAggregateOperationAllowed => 460,
            Self::UnsupportedTransport => 461,
            Self::DestinationUnreachable => 462,
            Self::DestinationProhibited => 463,
            Self::DataTransportNotReadyYet => 464,
            Self::NotificationReasonUnknown => 465,
            Self::KeyManagementError => 466,
            Self::ConnectionAuthorizationRequired => 470,
            Self::ConnectionCredentialsNotAccepted => 471,
            Self::FailureToEstablishSecureConnection => 472,
            Self::InternalServerError => 500,
            Self::NotImplemented => 501,
            Self::BadGateway => 502,
            Self::ServiceUnavailable => 503,
            Self::GatewayTimeout => 504,
            Self::RTSPVersionNotSupported => 505,
            Self::OptionNotSupported => 551,
            Self::ProxyUnavailable => 553,
            Self::Extension(code) => code.code(),
        }
    }

    /// The status code for a number.
    pub fn from_code(code: u16) -> Result<Self, InvalidStatusCode> {
        Ok(match code {
            100 => Self::Continue,
            200 => Self::Ok,
            201 => Self::Created,
            250 => Self::LowOnStorageSpace,
            300 => Self::MultipleChoices,
            301 => Self::MovedPermanently,
            302 => Self::Found,
            303 => Self::SeeOther,
            304 => Self::NotModified,
            305 => Self::UseProxy,
            400 => Self::BadRequest,
            401 => Self::Unauthorized,
            402 => Self::PaymentRequired,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            405 => Self::MethodNotAllowed,
            406 => Self::NotAcceptable,
            407 => Self::ProxyAuthenticationRequired,
            408 => Self::RequestTimeout,
            410 => Self::Gone,
            411 => Self::LengthRequired,
            412 => Self::PreconditionFailed,
            413 => Self::RequestMessageBodyTooLarge,
            414 => Self::RequestURITooLong,
            415 => Self::UnsupportedMediaType,
            451 => Self::ParameterNotUnderstood,
            452 => Self::Reserved,
            453 => Self::NotEnoughBandwidth,
            454 => Self::SessionNotFound,
            455 => Self::MethodNotValidInThisState,
            456 => Self::HeaderFieldNotValidForResource,
            457 => Self::InvalidRange,
            458 => Self::ParameterIsReadOnly,
            459 => Self::AggregateOperationNotAllowed,
            460 => Self::OnlyAggregateOperationAllowed,
            461 => Self::UnsupportedTransport,
            462 => Self::DestinationUnreachable,
            463 => Self::DestinationProhibited,
            464 => Self::DataTransportNotReadyYet,
            465 => Self::NotificationReasonUnknown,
            466 => Self::KeyManagementError,
            470 => Self::ConnectionAuthorizationRequired,
            471 => Self::ConnectionCredentialsNotAccepted,
            472 => Self::FailureToEstablishSecureConnection,
            500 => Self::InternalServerError,
            501 => Self::NotImplemented,
            502 => Self::BadGateway,
            503 => Self::ServiceUnavailable,
            504 => Self::GatewayTimeout,
            505 => Self::RTSPVersionNotSupported,
            551 => Self::OptionNotSupported,
            553 => Self::ProxyUnavailable,
            _ if (FIRST_CODE..=LAST_CODE).contains(&code) => Self::Extension(ExtensionStatus(code)),
            _ => return Err(InvalidStatusCode::new(code)),
        })
    }

    pub(crate) fn from_wire(status: rtsp_types::StatusCode) -> Option<Self> {
        Self::from_code(u16::from(status)).ok()
    }

    pub(crate) fn to_wire(self) -> rtsp_types::StatusCode {
        rtsp_types::StatusCode::from(self.code())
    }

    /// The RFC 2326 reason phrase, or `"extension"` for a code outside the table.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Continue => "Continue",
            Self::Ok => "OK",
            Self::Created => "Created",
            Self::LowOnStorageSpace => "Low on Storage Space",
            Self::MultipleChoices => "Multiple Choices",
            Self::MovedPermanently => "Moved Permanently",
            Self::Found => "Found",
            Self::SeeOther => "See Other",
            Self::NotModified => "Not Modified",
            Self::UseProxy => "Use Proxy",
            Self::BadRequest => "Bad Request",
            Self::Unauthorized => "Unauthorized",
            Self::PaymentRequired => "Payment Required",
            Self::Forbidden => "Forbidden",
            Self::NotFound => "Not Found",
            Self::MethodNotAllowed => "Method Not Allowed",
            Self::NotAcceptable => "Not Acceptable",
            Self::ProxyAuthenticationRequired => "Proxy Authentication Required",
            Self::RequestTimeout => "Request Timeout",
            Self::Gone => "Gone",
            Self::LengthRequired => "Length Required",
            Self::PreconditionFailed => "Precondition Failed",
            Self::RequestMessageBodyTooLarge => "Request Message Body Too Large",
            Self::RequestURITooLong => "Request-URI Too Long",
            Self::UnsupportedMediaType => "Unsupported Media Type",
            Self::ParameterNotUnderstood => "Parameter Not Understood",
            Self::Reserved => "Reserved",
            Self::NotEnoughBandwidth => "Not Enough Bandwidth",
            Self::SessionNotFound => "Session Not Found",
            Self::MethodNotValidInThisState => "Method Not Valid in This State",
            Self::HeaderFieldNotValidForResource => "Header Field Not Valid for Resource",
            Self::InvalidRange => "Invalid Range",
            Self::ParameterIsReadOnly => "Parameter Is Read-Only",
            Self::AggregateOperationNotAllowed => "Aggregate Operation Not Allowed",
            Self::OnlyAggregateOperationAllowed => "Only Aggregate Operation Allowed",
            Self::UnsupportedTransport => "Unsupported Transport",
            Self::DestinationUnreachable => "Destination Unreachable",
            Self::DestinationProhibited => "Destination Prohibited",
            Self::DataTransportNotReadyYet => "Data Transport Not Ready Yet",
            Self::NotificationReasonUnknown => "Notification Reason Unknown",
            Self::KeyManagementError => "Key Management Error",
            Self::ConnectionAuthorizationRequired => "Connection Authorization Required",
            Self::ConnectionCredentialsNotAccepted => "Connection Credentials Not Accepted",
            Self::FailureToEstablishSecureConnection => "Failure to Establish Secure Connection",
            Self::InternalServerError => "Internal Server Error",
            Self::NotImplemented => "Not Implemented",
            Self::BadGateway => "Bad Gateway",
            Self::ServiceUnavailable => "Service Unavailable",
            Self::GatewayTimeout => "Gateway Timeout",
            Self::RTSPVersionNotSupported => "RTSP Version Not Supported",
            Self::OptionNotSupported => "Option Not Supported",
            Self::ProxyUnavailable => "Proxy Unavailable",
            Self::Extension(_) => "extension",
        }
    }

    /// Whether the code is `1xx`.
    pub fn is_informational(self) -> bool {
        INFORMATIONAL.contains(&self.code())
    }

    /// Whether the code is `2xx`.
    pub fn is_success(self) -> bool {
        SUCCESS.contains(&self.code())
    }

    /// Whether the code is `3xx`.
    pub fn is_redirection(self) -> bool {
        REDIRECTION.contains(&self.code())
    }

    /// Whether the code is `4xx`.
    pub fn is_client_error(self) -> bool {
        CLIENT_ERROR.contains(&self.code())
    }

    /// Whether the code is `5xx`.
    pub fn is_server_error(self) -> bool {
        SERVER_ERROR.contains(&self.code())
    }
}

impl TryFrom<u16> for StatusCode {
    type Error = InvalidStatusCode;

    fn try_from(code: u16) -> Result<Self, InvalidStatusCode> {
        Self::from_code(code)
    }
}

impl From<StatusCode> for u16 {
    fn from(status: StatusCode) -> Self {
        status.code()
    }
}

impl fmt::Display for StatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Extension(code) => write!(f, "Status Code {}", code.code()),
            other => f.write_str(other.name()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_three_digit_code_round_trips_and_has_one_value() {
        for code in FIRST_CODE..=LAST_CODE {
            let status = StatusCode::from_code(code).expect("three digits");
            assert_eq!(status.code(), code);
            assert_eq!(StatusCode::from_code(status.code()), Ok(status));
        }
        assert_eq!(StatusCode::from_code(200), Ok(StatusCode::Ok));
    }

    #[test]
    fn a_code_that_is_not_three_digits_is_refused() {
        for bad in [0, 5, 99, 1000, u16::MAX] {
            assert_eq!(StatusCode::from_code(bad), Err(InvalidStatusCode::new(bad)));
        }
        assert_eq!(InvalidStatusCode::new(99).get(), 99);
    }

    #[test]
    fn extension_codes_are_three_digits_at_both_ends() {
        for code in [101, 999] {
            assert_eq!(
                StatusCode::from_code(code),
                Ok(StatusCode::Extension(ExtensionStatus(code)))
            );
        }
        for code in [99, 1000] {
            assert_eq!(
                StatusCode::from_code(code),
                Err(InvalidStatusCode::new(code))
            );
            assert_eq!(
                StatusCode::from_wire(rtsp_types::StatusCode::from(code)),
                None
            );
        }
    }

    #[test]
    fn the_rfc_2326_codes_that_were_missing_are_named() {
        for (code, name) in [
            (201, "Created"),
            (250, "Low on Storage Space"),
            (300, "Multiple Choices"),
            (411, "Length Required"),
        ] {
            let status = StatusCode::from_code(code).expect("three digits");
            assert!(
                !matches!(status, StatusCode::Extension(_)),
                "{code} is an RFC 2326 code"
            );
            assert_eq!(status.name(), name);
            assert_eq!(status.code(), code);
        }
        assert!(StatusCode::Created.is_success());
        assert!(StatusCode::LowOnStorageSpace.is_success());
        assert!(StatusCode::MultipleChoices.is_redirection());
        assert!(StatusCode::LengthRequired.is_client_error());
    }

    #[test]
    fn classes() {
        assert!(StatusCode::Ok.is_success());
        assert!(StatusCode::Found.is_redirection());
        assert!(StatusCode::SessionNotFound.is_client_error());
        assert!(StatusCode::NotImplemented.is_server_error());
        assert!(StatusCode::Continue.is_informational());
    }
}
