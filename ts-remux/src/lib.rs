#![doc = include_str!("../README.md")]
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

mod config;
mod error;
mod input;
mod out;
mod pidmap;
mod pidwalk;
mod psi;
mod remux;
mod slot;
mod timeline;

pub use config::{
    Bitrate, InputConfig, InputId, Overflow, Pacing, PidAllocator, RemuxConfig, RemuxLimits,
    Selection,
};
pub use error::{ConfigError, Error};
pub use out::{Event, Out, TableKind};
pub use remux::{Fed, Remux};
