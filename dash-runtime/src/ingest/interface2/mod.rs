//! DASH-IF Live Media Ingest Interface-2 (DASH and HLS ingest): both ends,
//! sans-IO.
//!
//! In Interface-2 the ingest source sends a complete presentation, manifests
//! and media objects, and the receiving entity holds and serves them as
//! received (DASH-IF Live Media Ingest v1.3 §7,
//! `private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`;
//! the interface identifier the spec gives in §7.4 is
//! `http://dashif.org/ingest/v1.2/interface-2`, see [`INTERFACE_2_IDENTIFIER`]).
//!
//! - [`receiver`]: the receiving entity. [`receiver::Receiver::admit`]
//!   decides a request from its head (method, path, `Content-Type`,
//!   `Content-Length`) and answers a refusal with the §5.3 status;
//!   [`receiver::Receiver::store`], [`receiver::Receiver::delete`] and
//!   [`receiver::Receiver::fetch`] keep the objects. The host owns the
//!   socket and the body reading.
//! - [`sender`]: the ingest source. [`sender::Sender`] turns initialization
//!   segments and finished CMAF segments into the PUTs of an HLS
//!   presentation, in the §7.3.4 order, and decides retries, redirects,
//!   give-ups, discontinuities and deletes from each outcome. The host
//!   performs each request.
//! - [`object`]: the Table 6 extensions and media types both ends share.
//!
//! Neither end reads a clock or touches a socket. Nothing here processes the
//! media: Interface-2 is for workflows that need no processing after
//! encoding (§7), so a receiver holds bytes and a sender sends what its host
//! segmented.

pub mod object;
pub mod receiver;
pub mod sender;

/// The identifier of Interface-2 as §7.4 of the v1.3 text gives it (the text
/// still names version 1.2 there).
pub const INTERFACE_2_IDENTIFIER: &str = "http://dashif.org/ingest/v1.2/interface-2";
