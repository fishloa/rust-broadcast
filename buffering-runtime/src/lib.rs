//! A sans-IO playout buffer controller for live MPEG-TS players. It measures
//! how unevenly the data arrives (packet delay variation as RFC 5481 defines
//! it, with the RFC 3550 interarrival jitter reported beside it), remembers
//! the stalls it has seen, and tells the player when to start, pause and
//! resume and how deep the buffer has to be. The measurement follows those
//! RFCs; the policy (start and resume thresholds, target sizing, stall memory)
//! is implementation-defined, because no standard specifies one, and its
//! numbers come from real delivery traces documented in the design.
//!
//! [`BufferController`] takes the caller's monotonic clock and three inputs:
//! a chunk arrived (with its PCR, which feeds the estimator only), the end of
//! the media the demuxer has delivered on each rendered track (a PTS-domain
//! [`Clock27`] position), and a periodic
//! tick with the renderer's position. It returns [`Event`]s: `StartPlaying`,
//! `Pause`, `Resume` and target changes. It is integer-only and
//! `no_std` + `alloc`, panics on no input, keeps bounded memory, and exposes a
//! plain-data C ABI ([`EventRecord`], [`ABI_VERSION`]). `broadcast-client`
//! drives it for TS over HTTP.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: [`config::JitterConfig`], [`config::PolicyConfig`] and
//! [`config::ControllerConfig`]. A preset delivers a damaged unit flagged;
//! dropping it is the caller's opt-in.
//!
//! # Quickstart
//!
//! Feed chunks and media positions until the controller says to start:
//!
//! ```rust
//! use broadcast_core::stage::Instant;
//! use core::time::Duration;
//!
//! use broadcast_common::clock33::Clock27;
//! use buffering_runtime::{BufferController, ControllerConfig, Event, pts90k_to_clock27};
//!
//! // Every number comes from the profile's preset; replace any with its setter.
//! let config = ControllerConfig::for_profile(broadcast_core::Profile::Server)
//!     .with_event_queue_cap(16)
//!     .with_max_tracks(16);
//! let mut c = BufferController::new(config, None).unwrap();
//! let mut now = Duration::ZERO; // your monotonic clock, as a span since its origin
//! let mut pcr = Clock27::from_27mhz(1_000_000).unwrap(); // 27 MHz tick count, from the TS
//! let mut pts = 90_000u64; // 90 kHz, from the demuxed video
//! let mut started = false;
//! while !started {
//!     now += Duration::from_millis(35);
//!     pcr = Clock27::from_27mhz((pcr.ticks() + 35_000 * 27) % broadcast_common::clock33::PCR_WRAP_27MHZ).unwrap();
//!     pts += 35 * 90;
//!     c.on_chunk(Instant::after_epoch(now), 1316, Some(pcr));
//!     c.on_media(Instant::after_epoch(now), pts90k_to_clock27(pts).unwrap());
//!     c.on_tick(Instant::after_epoch(now), None); // renderer not running yet
//!     while let Some(ev) = c.poll_event() {
//!         if let Event::StartPlaying { media_27mhz, .. } = ev {
//!             // set the renderer clock to media_27mhz and rate 1
//!             let _ = media_27mhz;
//!             started = true;
//!         }
//!     }
//! }
//! assert!(c.target() <= config.policy.max);
//! ```
//!
//! # How do I...
//!
//! - Start the renderer once enough is buffered: [`BufferController`],
//!   [`Event::StartPlaying`], `examples/live_loop.rs`.
//! - Pause and resume across a delivery gap: [`Event::Pause`],
//!   [`Event::Resume`], `examples/live_loop.rs`.
//! - Judge the lead on audio and video together:
//!   [`BufferController::on_track_media`],
//!   [`BufferController::register_track`], `examples/multi_track.rs`.
//! - Replay a recorded delivery trace offline: [`BufferController::on_chunk`],
//!   `examples/replay_trace.rs`.
//! - Record what a host fed the controller and replay it:
//!   [`input_log::InputLog`], `examples/replay_input_log.rs`.
//! - Carry the stall memory to the next channel change:
//!   [`BufferController::snapshot_memory`], [`StallMemorySnapshot::aged`]; no
//!   example yet.
//! - Measure delivery jitter on its own: [`DeliveryJitter`]; no example yet.
//! - Hand events to C: [`Event::to_record`], [`EventRecord`]; no example yet.
//! - Pace a live TS sender on its PCR timeline: [`pacer::PcrPacer`],
//!   [`pacer::PacerConfig`], `examples/pace_ts_file.rs`. It is the sender-side
//!   counterpart of this receiver controller: each packet's release time is
//!   the anchor plus its PCR elapsed time, with 33-bit wrap handled by
//!   `broadcast_common::clock33`. It never reads a clock or chooses a number;
//!   the preset values and the caller's setters are documented in [`pacer`].
//!
//! # Modules
//!
//! Control: [`controller`] (the state machine), [`config`] (the caller's
//! configuration and the documented policy values), [`events`] (states,
//! hints, events, statistics and the C records), [`error`].
//!
//! Sender pacing: [`pacer`] (the shared `pacer::clock` core, the sans-IO PCR
//! pacer [`pacer::PcrPacer`] and the sans-IO RTP send pacer
//! [`pacer::RtpSendPacer`], each with its caller-owned policy).
//!
//! Measurement: [`jitter`] (the delay-variation estimator, usable alone),
//! [`window`] (sliding minimum), [`histogram`] (forgetting histogram of
//! interval maxima), [`stall_memory`] (max-hold with decay), [`policy`] (the
//! target follower).
//!
//! Positions and tracks: [`time`] (spans and positions on the public
//! surface), [`tracks`] (per-track media ends and their minimum).
//!
//! Diagnostics: [`input_log`] (record and replay a host's inputs).
//!
//! # Feature flags
//!
//! - `std` (default): the standard library; without it the crate is `no_std`
//!   with `alloc`.
//! - `serde`: `Serialize` on the public data types; `Deserialize` on the
//!   configurations and [`StallMemorySnapshot`].
//!
//! # Spec citations
//!
//! RFC 5481 §4.2 and §7.1.2 (packet delay variation), RFC 3550 §6.4.1 and
//! Appendix A.8 (interarrival jitter). The PCR pacer's 1 s step limit is ten
//! times the 100 ms maximum PCR repetition of ISO/IEC 13818-1 §2.7.2
//! (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`); its other
//! preset values are sender-side policy. The policy is this crate's own; the
//! design and the trace analysis are in
//! [`docs/buffering-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/buffering-runtime/DESIGN.md).
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod config;
pub mod controller;
pub mod error;
pub mod events;
pub mod histogram;
pub mod input_log;
pub mod jitter;
pub mod pacer;
pub mod policy;
pub mod presets;
pub mod stall_memory;
pub mod time;
pub mod tracks;
pub mod window;

pub use config::{ControllerConfig, JitterConfig, PolicyConfig};
pub use controller::BufferController;
pub use error::{ConfigField, Error};
pub use events::{Event, EventRecord, Hint, Reason, State, Stats, kind};
pub use jitter::{DeliveryJitter, JitterEstimate, SampleOutcome};
pub use pacer::{
    PacerConfig, PacerEvent, PacerStats, Pcr27, PcrPacer, Reading, ReanchorCause, Release, Rtp,
    RtpPacingEvent, RtpSendError, RtpSendPacer, RtpSpreadConfig,
};
pub use stall_memory::StallMemorySnapshot;
pub use time::{
    MAX_DIFFERENCE_ERROR, duration_add, duration_between, instant_micros, micros_as_duration,
    window_micros,
};
pub use tracks::{COALESCE, DEFAULT_TRACK};

use broadcast_common::clock33::Clock27;

use broadcast_common::clock33::{PCR_EXT_MODULUS, WRAP_33BIT};

/// C-ABI revision of the plain-data surface ([`EventRecord`], the `u32`
/// codes of [`State`]/[`Reason`]/[`Hint`], the event [`kind`] codes). Bumped
/// when any of them changes shape or meaning. Version 2 added the
/// `track` / `track_valid` pair to [`EventRecord`] (40 bytes, was 32).
pub const ABI_VERSION: u32 = 2;

/// A 90 kHz PTS (33-bit, wrapped) as a playback-domain position: `PTS x 300`,
/// exact and wrap-consistent (one PTS wrap is one `PCR_WRAP_27MHZ`).
///
/// # Errors
/// [`broadcast_common::clock33::ClockOutOfRange`] when the product leaves the
/// 27 MHz clock: `PTS x 300` is always below `2^33 x 300`, so only a caller's
/// own value at the top of the 33-bit range can be over.
pub fn pts90k_to_clock27(pts: u64) -> Result<Clock27, broadcast_common::clock33::ClockOutOfRange> {
    let ticks = (pts % WRAP_33BIT) * PCR_EXT_MODULUS;
    Clock27::from_27mhz(ticks)
}
