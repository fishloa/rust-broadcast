#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(test)]
mod auth;
pub mod client;
#[cfg(feature = "tokio")]
mod codec;
pub mod config;
pub mod error;
mod framing;
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub mod fuzz_support;
pub mod interleaved;
#[cfg(feature = "tokio")]
pub mod io;
pub mod limits;
mod method;
pub mod play;
mod rfc2326_lex;
pub mod sdp;
pub mod server;
mod server_config;
pub mod session_header;
mod session_id;
pub mod state;
mod status;
#[cfg(test)]
mod test_support;
#[cfg(feature = "tls")]
pub mod tls;
pub mod transport;

pub use client::{ClientEvent, ClientSession, HandleOutcome, RequestBytes, RtpInfoEntry};
#[cfg(feature = "tokio")]
pub use config::RtspClientIoConfig;
pub use config::{DEFAULT_USER_AGENT, FIRST_CSEQ, RtspClientConfig, SessionIdSource};
pub use error::{
    Error, FrameError, HeaderSerializeError, IoContext, MessageKind, Result, SdpParseError,
    SessionParseError, TransportParseError,
};
pub use interleaved::InterleavedFrame;
#[cfg(feature = "tokio")]
pub use io::{AsyncRtspClient, AsyncRtspServer};
pub use limits::RtspLimits;
pub use play::{PlannedSetup, PlayPlan, PlaySession, PlayTrack, SkippedMedia};
pub use server::{ServerEvent, ServerSession};
pub use server_config::{DEFAULT_SERVER_HEADER, RtspServerConfig};
pub use session_header::SessionHeader;
pub use session_id::SessionId;
pub use state::SessionState;
pub use transport::{Delivery, LowerTransport, Transport, TransportMode, TransportSpec};

pub use sdp::session_description;

pub use method::{ExtensionMethod, InvalidMethod, Method};
pub use status::{ExtensionStatus, InvalidStatusCode, StatusCode};

/// Default TCP port for `rtsp://` (RFC 2326 §1 / IANA `rtsp`).
pub const RTSP_DEFAULT_PORT: u16 = 554;

/// Default TCP port for `rtsps://` (RTSP over TLS; IANA `rtsps`).
pub const RTSPS_DEFAULT_PORT: u16 = 322;

/// The RFC this engine implements.
pub const RFC: &str = "RFC 2326";
