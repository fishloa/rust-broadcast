//! Subtitle decoder state — ETSI EN 300 743 V1.6.1 §5.
//!
//! The decoder model of §5.1 (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`, which also carries the
//! `page_time_out` and `non_modifying_colour_flag` semantics of §7.2.2 and
//! §7.2.5): one subtitle service's segments grouped into display sets, the
//! page state machine over them, and the compositing of a page into RGBA.

pub(crate) mod display_set;

pub use display_set::{DisplaySet, DisplaySetCollector, OwnedDisplaySet, ServicePages};
pub(crate) mod render;
pub mod state;
