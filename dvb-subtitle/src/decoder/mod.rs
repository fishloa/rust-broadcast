//! Subtitle decoder state — ETSI EN 300 743 V1.6.1 §5.
//!
//! The decoder model of §5.1 (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`): one subtitle service's
//! segments grouped into display sets.

pub(crate) mod display_set;

pub use display_set::{DisplaySet, DisplaySetCollector, OwnedDisplaySet, ServicePages};
