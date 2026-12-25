//! Any header value of `v2`, so that one harness can drive all of them.

use core::fmt;

use broadcast_core::Profile;
use rtsp_runtime::v2::{
    AcceptRanges, CSeq, Connection, Date, HeaderError, HeaderFault, HeaderLimits, HeaderName,
    IfMatch, IfModifiedSince, IfNoneMatch, LastModified, MediaProperties, MediaRange, MessageTag,
    NotifyReason, Parsed, PipelineId, ProxySupported, Reading, RequestStatus, Require, RetryAfter,
    RtpInfo, Scale, SeekStyle, Session, Speed, Supported, TerminateReason, TimeRange, Timestamp,
    TransportAnswer, TransportOffer, Unsupported,
};

pub fn limits() -> HeaderLimits {
    HeaderLimits::for_profile(Profile::Server)
}

/// A request's `Transport` and a response's are different types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Request,
    Response,
}

macro_rules! typed {
    ($($ty:ident => $header:ident),+ $(,)?) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Typed { $($ty($ty)),+ }

        $(impl From<$ty> for Typed { fn from(v: $ty) -> Self { Self::$ty(v) } })+

        impl fmt::Display for Typed {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $(Self::$ty(v) => write!(f, "{v}")),+
                }
            }
        }

        impl Typed {
            pub fn header(&self) -> HeaderName {
                match self {
                    $(Self::$ty(_) => $ty::HEADER),+
                }
            }
        }

        fn read_one(header: HeaderName, side: Side, value: &[u8], limits: &HeaderLimits, reading: Reading) -> Read {
            match header {
                $(HeaderName::$header if applies(stringify!($ty), side) => split($ty::parse(value, limits, reading)),)+
                other => panic!("{other} has no type"),
            }
        }
    };
}

typed!(
    AcceptRanges => AcceptRanges,
    CSeq => CSeq,
    Connection => Connection,
    Date => Date,
    IfMatch => IfMatch,
    IfModifiedSince => IfModifiedSince,
    IfNoneMatch => IfNoneMatch,
    LastModified => LastModified,
    MediaProperties => MediaProperties,
    MediaRange => MediaRange,
    MessageTag => MTag,
    NotifyReason => NotifyReason,
    PipelineId => PipelinedRequests,
    ProxySupported => ProxySupported,
    RequestStatus => RequestStatus,
    Require => Require,
    RetryAfter => RetryAfter,
    RtpInfo => RtpInfo,
    Scale => Scale,
    SeekStyle => SeekStyle,
    Session => Session,
    Speed => Speed,
    Supported => Supported,
    TerminateReason => TerminateReason,
    TimeRange => Range,
    Timestamp => Timestamp,
    TransportAnswer => Transport,
    TransportOffer => Transport,
    Unsupported => Unsupported,
);

fn applies(ty: &str, side: Side) -> bool {
    match ty {
        "TransportOffer" => side == Side::Request,
        "TransportAnswer" => side == Side::Response,
        _ => true,
    }
}

pub type Read = Result<(Typed, Vec<HeaderFault>), HeaderFault>;

fn split<T: Into<Typed>>(parsed: Result<Parsed<T>, HeaderError>) -> Read {
    match parsed {
        Ok(parsed) => {
            let (value, reports) = parsed.into_parts();
            let value = value.into();
            assert!(reports.iter().all(|r| r.header() == value.header()));
            Ok((value, reports.iter().map(|r| r.fault().clone()).collect()))
        }
        Err(error) => {
            assert!(error.reports().iter().all(|r| r.header() == error.header()));
            Err(error.fault().clone())
        }
    }
}

/// Best-effort reading under other limits than [`limits`].
pub fn read_limited(header: HeaderName, side: Side, value: &[u8], limits: &HeaderLimits) -> Read {
    read_one(header, side, value, limits, Reading::BestEffort)
}

pub fn read(header: HeaderName, side: Side, value: impl AsRef<[u8]>, reading: Reading) -> Read {
    read_one(header, side, value.as_ref(), &limits(), reading)
}

/// Every header with every type that reads it.
pub fn all_kinds() -> impl Iterator<Item = (HeaderName, Side)> {
    HeaderName::ALL.iter().flat_map(|&header| {
        let sides: &[Side] = if header == HeaderName::Transport {
            &[Side::Request, Side::Response]
        } else {
            &[Side::Request]
        };
        sides.iter().map(move |&side| (header, side))
    })
}
