#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod abr;
pub mod backoff;
pub mod canonical;
pub mod content_range;
pub mod failures;
#[cfg(feature = "http-date")]
pub mod http_date;
#[cfg(feature = "jiff")]
pub mod mono_utc;
pub mod net;
pub mod range;
pub mod range_request;
pub mod range_conv;
pub mod timeouts;
#[cfg(feature = "socket2")]
pub mod udp_bind;
#[cfg(feature = "url")]
pub mod url_ref;
pub mod weighted_queue;
