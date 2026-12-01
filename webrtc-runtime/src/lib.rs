#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

extern crate alloc;

pub mod error;
mod http_util;
pub mod ice;
pub mod ice_fragment;
#[cfg(feature = "media")]
#[cfg_attr(docsrs, doc(cfg(feature = "media")))]
pub mod media;
#[cfg(feature = "media")]
#[cfg_attr(docsrs, doc(cfg(feature = "media")))]
pub mod offer;
pub mod sdp;
pub mod session;
mod session_common;
pub mod whep;
pub mod whip;

pub use error::{AuthFailure, Error};
pub use session_common::AuthBounds;
