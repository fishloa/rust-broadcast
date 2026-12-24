//! RTSP 2.0 (RFC 7826): the typed headers, behind the cargo feature `rtsp2`.
//!
//! **There is no RTSP 2.0 client or server here yet**, only the header values one is built from.
//! The engines of this crate ([`ClientSession`](crate::ClientSession),
//! [`ServerSession`](crate::ServerSession)) speak RTSP 1.0.
//!
//! Every type has a `parse` for a received field value and writes the canonical value through
//! `Display`. All of them are checked values: a header built or parsed here holds no control
//! character, so writing it cannot start another header.
//!
//! # Reading
//!
//! [`Reading`] picks what a broken part does. [`Reading::BestEffort`], for a client, leaves it out
//! and adds a [`HeaderReport`] to the [`Parsed`] result. [`Reading::Strict`], for a server, stops
//! with a [`HeaderError`] that names the header. It is one parser: strict reading stops where best
//! effort would report. Both read what the RFC tells a receiver to ignore in the same way.
//!
//! What stays an error in best-effort reading: a value over a [`HeaderLimits`] cap, one that is not
//! UTF-8 or holds a control character, a single value that is broken, a list of which every element
//! is broken, and a `Transport` answer whose specification is not understood. A client that can do
//! without the header turns the [`HeaderError`] into a
//! [`Damage`](broadcast_core::damage::Damage), as it does each [`HeaderReport`].
//!
//! ```
//! use broadcast_core::Profile;
//! use rtsp_runtime::v2::{HeaderFault, HeaderLimits, Reading, Session, TimeRange};
//!
//! let limits = HeaderLimits::for_profile(Profile::Device);
//!
//! let session = Session::parse("OccldOFF ; Timeout = 90", &limits, Reading::Strict)?;
//! assert_eq!(session.value().timeout().as_secs(), 90);
//! assert_eq!(session.value().to_string(), "OccldOFF;timeout=90");
//!
//! let (session, reports) = Session::parse("OccldOFF;timeout=soon", &limits, Reading::BestEffort)?
//!     .into_parts();
//! assert_eq!(session.timeout().as_secs(), 60);
//! assert_eq!(reports[0].fault(), HeaderFault::Syntax("timeout"));
//!
//! let refused = TimeRange::parse("npt=1:2:3:4-", &limits, Reading::BestEffort).unwrap_err();
//! assert_eq!(refused.to_string(), "invalid Range header: npt-time: not the RFC 7826 syntax");
//! # Ok::<(), rtsp_runtime::v2::HeaderError>(())
//! ```
//!
//! # Types
//!
//! | Header | Type |
//! |---|---|
//! | `Accept-Ranges` | [`AcceptRanges`] of [`RangeFormat`] |
//! | `Connection` | [`Connection`] of [`ConnectionOption`] |
//! | `CSeq` | [`CSeq`] |
//! | `Date` | [`Date`] |
//! | `Media-Properties` | [`MediaProperties`] |
//! | `Media-Range` | [`MediaRange`] of [`TimeRange`] |
//! | `Notify-Reason` | [`NotifyReason`] |
//! | `Pipelined-Requests` | [`PipelineId`] |
//! | `Range` | [`TimeRange`] |
//! | `Request-Status` | [`RequestStatus`] |
//! | `Require`, `Supported`, `Unsupported`, `Proxy-Supported` | [`Require`], [`Supported`], [`Unsupported`], [`ProxySupported`] of [`FeatureTag`] |
//! | `Retry-After` | [`RetryAfter`] |
//! | `RTP-Info` | [`RtpInfo`] of [`StreamInfo`] |
//! | `Scale`, `Speed` | [`Scale`], [`Speed`] over [`Decimal`] |
//! | `Seek-Style` | [`SeekStyle`] |
//! | `Session` | [`Session`] with a [`SessionToken`] |
//! | `Terminate-Reason` | [`TerminateReason`] |
//! | `Timestamp` | [`Timestamp`] |
//! | `Transport` in a request | [`TransportOffer`] |
//! | `Transport` in a response | [`TransportAnswer`] of one [`TransportSpec`] |
//!
//! SRTP (`RTP/SAVP`, `RTP/SAVPF`, MIKEY) and RTP over its own TCP connections are not implemented:
//! such a `Transport` specification is kept as [`OfferEntry::Ignored`]. RFC 7826 §21.2.2 requires
//! SRTP of every agent that supports RTP, so this is not a fully conforming implementation.
//!
//! Spec: RFC 7826 §4 (parameters), §18 (headers), §20 (syntax) and App. C (RTP transport), in
//! `private/specs-verified/rtp/rtsp2/`. Design: `docs/rtsp-runtime/RTSP2-DESIGN.md`.

mod control;
mod limits;
mod media;
mod range;
mod reader;
mod rtp_info;
mod session;
mod transport;
mod value;

pub use control::{
    Connection, ConnectionOption, Date, FeatureTag, NotifyReason, ProxySupported, RequestStatus,
    Require, RetryAfter, Supported, TerminateCause, TerminateReason, Timestamp, Unsupported,
};
pub use limits::HeaderLimits;
pub use media::{
    ContentModification, MediaProperties, MediaProperty, MediaRange, PropertyExtension,
    RandomAccess, Retention, Scale, ScaleSpan, SeekStyle, Speed,
};
pub use range::{
    AcceptRanges, ExtensionRange, Interval, NptPosition, NptTime, RangeFormat, SmpteRange,
    SmpteRate, SmpteTime, TimeRange, UtcTime,
};
pub use reader::{HeaderError, HeaderFault, HeaderName, HeaderReport, Parsed, Reading};
pub use rtp_info::{RtpInfo, SsrcInfo, StreamInfo};
pub use session::{DEFAULT_SESSION_TIMEOUT, Session, SessionToken};
pub use transport::{
    Address, AddressPair, Delivery, Host, HostName, IgnoredSpec, InterleavedChannels, OfferEntry,
    Route, RtpProfile, TransportAnswer, TransportOffer, TransportSpec,
};
pub use value::{CSeq, Decimal, DeltaSeconds, ExtensionToken, Parameter, PipelineId};
