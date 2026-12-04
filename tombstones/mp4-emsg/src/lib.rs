#![no_std]
#![deny(missing_docs)]

//! Deprecated: `mp4-emsg` moved to `isobmff` as [`isobmff::emsg`](https://docs.rs/isobmff/latest/isobmff/emsg/).
//!
//! This crate no longer contains code. It exists only so crates.io can carry a
//! final deprecation notice; add `isobmff` and parse the box there instead.
//!
//! ```ignore
//! // Before (mp4-emsg 0.9):
//! use mp4_emsg::EmsgBox;
//! let emsg = EmsgBox::parse(bytes)?;
//!
//! // After (isobmff):
//! use isobmff::emsg::EmsgBox;
//! let emsg = EmsgBox::parse(bytes)?;
//! ```
