//! WHEP (draft-ietf-wish-whep) — WebRTC-HTTP Egress Protocol.
//!
//! Sans-IO state machines for both player (viewer) and server
//! (media server endpoint) sides of the WHEP signalling exchange.

pub mod player;
pub mod server;
#[cfg(feature = "media")]
#[cfg_attr(docsrs, doc(cfg(feature = "media")))]
pub mod viewer;

/// Content types used in WHEP signalling.
pub use crate::session::content_type;

pub use crate::http_util::check_offer_content_type;

/// HTTP status codes specific to WHEP (superset of WHIP).
pub mod status {
    /// Resource created; the SDP offer/answer is in the response body.
    pub const CREATED: u16 = 201;
    /// Request succeeded with no response body (e.g. a successful PATCH/DELETE).
    pub const NO_CONTENT: u16 = 204;
    /// The resource has moved; retry against the `Location` header.
    pub const TEMPORARY_REDIRECT: u16 = 307;
    /// The request body or headers were malformed.
    pub const BAD_REQUEST: u16 = 400;
    /// The server is counter-offering rather than accepting the client's SDP.
    pub const NOT_ACCEPTABLE: u16 = 406;
    /// No publisher is currently active for the requested resource.
    pub const CONFLICT: u16 = 409;
    /// The `If-Match` `ETag` precondition on the request failed.
    pub const PRECONDITION_FAILED: u16 = 412;
    /// The request was well-formed but semantically invalid (e.g. bad SDP).
    pub const UNPROCESSABLE_CONTENT: u16 = 422;
    /// The server requires an `If-Match` precondition the request omitted.
    pub const PRECONDITION_REQUIRED: u16 = 428;
    /// The server is temporarily unable to accept the request.
    pub const SERVICE_UNAVAILABLE: u16 = 503;
}
