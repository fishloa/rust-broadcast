//! Which RTSP version a pull plays in, and what the host is told about it.
//!
//! The types are those of `rtsp_runtime::auto::version`, re-exported here for the RTSP source;
//! their documentation is the policy table, the downgrade warning and the rules for remembering a
//! server.
//!
//! [`RtspVersionPolicy`] is the caller's choice. A [`crate::Config`] built with
//! [`crate::Config::for_profile`] chooses by itself ([`RtspVersionPolicy::Rtsp2Preferred`] with the
//! profile's preset), and one built with [`crate::Config::new`] plays RTSP 1.0, as it always did,
//! and sends the same bytes. With a policy that allows RTSP 2.0 (RFC 7826) the session first asks
//! the server with an `OPTIONS` in 2.0 that carries no credentials (Appendix H), and tells the host
//! what it chose and why in [`crate::Event::RtspVersion`].
//!
//! `Event::RtspVersion` reports the version, the reason and whether it is a downgrade; a
//! downgrade is always reported and never silent, and a party on the path can cause one (answering
//! first in 1.0, or dropping the probe): use `rtsps://` where credentials matter and
//! [`RtspVersionPolicy::Rtsp2Only`] where 1.0 must not be played.

pub use rtsp_runtime::auto::version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionChosen, RtspVersionPolicy,
    RtspVersionReason, RtspWithheld,
};
