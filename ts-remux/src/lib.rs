//! MPEG-2 transport stream remultiplexer (ITU-T H.222.0 / ISO/IEC 13818-1,
//! ETSI EN 300 468): several SPTS or MPTS inputs in, one constant-bitrate MPTS
//! out. It selects programmes per input, maps PIDs and programme numbers
//! injectively, regenerates PAT, PMT, CAT and SDT through `dvb-si`, forwards EIT
//! actual with its identity rewritten, and recomputes every PCR from the output
//! slot in which its packet leaves.
//!
//! [`Remux`] is a sans-IO `broadcast_core::stage::Stage`: feed it whole
//! 188-byte packets tagged with an [`InputId`] through [`Fed`], poll it for
//! [`Out`] items. It owns no socket, reads no clock and opens no file, and every
//! bound is the caller's ([`RemuxLimits`] is a literal with no `Default`).
//! It sits on `mpeg-ts`, `dvb-si`, `broadcast-common` and `broadcast-core`, and
//! is `no_std` + `alloc` without the `std` feature; the `ts-remux` binary
//! (feature `cli`) is one application of it. It does not recover input clocks,
//! multiplex statistically, switch inputs seamlessly or verify T-STD.
//!
//! # Reference pages
//!
//! - [`pages::behaviour`]: behaviour in detail
//! - [`pages::cli`]: the command-line tool
//! - [`pages::gaps`]: what it does not do
//! - [`pages::limits_and_pacing`]: pacing and queue limits
//! - [`pages::verification`]: how the output is verified
//!
//! # Quickstart
//!
//! Remultiplex one capture to a 38 Mbit/s output with free pacing:
//!
//! ```rust
//! use std::fs::File;
//! use std::io::Read;
//! use std::num::NonZeroUsize;
//! use std::time::Duration;
//!
//! use broadcast_core::stage::{Instant, Stage};
//! use mpeg_ts::pid::Pid;
//! use ts_remux::{
//!     Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux,
//!     RemuxConfig, RemuxLimits, Selection,
//! };
//!
//! let nz = |n: usize| NonZeroUsize::new(n).expect("non-zero");
//! let limits = RemuxLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_queued_packets_per_input(nz(8192))
//!     .with_max_displacement(Duration::from_millis(200))
//!     .with_startup_wait(Duration::ZERO)
//!     .with_pre_resolve_packets(8192)
//!     .with_max_burst_packets(nz(256))
//!     .with_max_programmes(nz(16))
//!     .with_si_gate_capacity(nz(1024))
//!     .with_max_si_queue_packets(nz(1024))
//!     .with_pcr_max_interval(Duration::from_millis(100))
//!     .with_max_pending_reports(nz(1024))
//!     .with_max_report_keys(256);
//! let range = PidAllocator::new(Pid::try_new(0x0100)?, Pid::try_new(0x1EFF)?)?;
//! let bitrate = Bitrate::bps(38_000_000).expect("within the slot clock");
//! let config = RemuxConfig::new(0x0001, bitrate, Pacing::Free, range, limits);
//! let mut remux = Remux::new(config)?;
//! remux.add_input(InputId::new(0), InputConfig::new(Selection::All, Overflow::Backpressure))?;
//!
//! let mut file = File::open("../fixtures/ts/h264-aac-40s.ts")?;
//! let mut chunk = vec![0u8; 64 * 188];
//! let mut fed = 0usize;
//! let mut output = Vec::new();
//! loop {
//!     while let Some(out) = remux.poll() {
//!         if let Out::Packets { bytes, .. } = out {
//!             output.extend_from_slice(&bytes);
//!         }
//!     }
//!     if remux.starving().next().is_none() {
//!         break;
//!     }
//!     let read = file.read(&mut chunk)?;
//!     let whole = read - read % 188;
//!     if whole == 0 || fed >= 4000 * 188 {
//!         remux.finish_input(InputId::new(0));
//!     } else {
//!         remux.feed(Fed { input: InputId::new(0), bytes: &chunk[..whole] }, Instant::ZERO)?;
//!         fed += whole;
//!     }
//! }
//! remux.finish()?;
//! while let Some(out) = remux.poll() {
//!     if let Out::Packets { bytes, .. } = out {
//!         output.extend_from_slice(&bytes);
//!     }
//! }
//! assert!(!output.is_empty() && output.chunks_exact(188).all(|p| p[0] == 0x47));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # How do I...
//!
//! - Configure the output and its bounds: [`RemuxConfig::new`], [`RemuxLimits`],
//!   [`Bitrate`], [`PidAllocator`], `examples/remux_files.rs`.
//! - Feed several inputs and drain the output from files: [`Remux::add_input`],
//!   [`Fed`], [`Remux::starving`], [`Pacing::Free`], `examples/remux_files.rs`.
//! - Release packets on a live clock: [`Pacing::Live`] with the `Stage` methods
//!   `next_deadline` and `on_deadline` on [`Remux`], `examples/live_paced.rs`.
//! - Take only some programmes of an input: [`Selection::Programmes`],
//!   `examples/overrides_and_reports.rs`.
//! - Pin output PIDs or programme numbers: [`InputConfig::pid_overrides`] and
//!   [`InputConfig::programme_overrides`], `examples/overrides_and_reports.rs`.
//! - Let the allocator move colliding PIDs: [`PidAllocator`],
//!   `examples/remux_files.rs`.
//! - Choose what happens when an input offers too much: [`Overflow`],
//!   `examples/live_paced.rs` (`DropNewest`) and `examples/remux_files.rs`
//!   (`Backpressure`).
//! - Read the drops, repairs and state changes: [`Out::Damage`], [`Out::Event`],
//!   [`Event`], `examples/overrides_and_reports.rs`.
//! - Cut over after a time-base break or remove a source: [`Remux::restart_input`],
//!   [`Remux::remove_input`], no example yet.
//! - Forward TDT/TOT from one input or repeat a NIT: [`RemuxConfig::time_source`],
//!   [`Remux::set_time_source`], [`RemuxConfig::nit`], no example yet.
//! - Remultiplex files from the shell: the `ts-remux` binary (`cli` feature), for
//!   example `ts-remux --output mux.ts --bitrate 38000000 --transport-stream-id 1
//!   --input 0=a.ts --input 1=b.ts`; `--select`, `--pid-map`, `--programme-map`,
//!   `--overflow`, `--time-source`, `--queue-packets`, `--original-network-id` and
//!   `--trace` are its other flags.
//!
//! # Modules
//!
//! The crate has no public modules; everything is re-exported at the root.
//!
//! - Configuration: [`RemuxConfig`], [`InputConfig`], [`RemuxLimits`],
//!   [`Bitrate`], [`Pacing`], [`Overflow`], [`Selection`], [`PidAllocator`],
//!   [`InputId`].
//! - The stage: [`Remux`] and its input type [`Fed`].
//! - Output: [`Out`], [`Event`], [`TableKind`].
//! - Errors: [`ConfigError`] for a rejected configuration, [`Error`] for a
//!   refused feed.
//!
//! # Choosing limits
//!
//! `RemuxLimits` has no `Default`. It offers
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
//! # Feature flags
//!
//! - `std` (default): forwards `std` to the sibling crates and `thiserror`;
//!   off gives `no_std` + `alloc`.
//! - `cli` (default): the `ts-remux` binary (`clap`); implies `std`.
//!
//! # Spec citations
//!
//! ITU-T H.222.0 / ISO/IEC 13818-1 clauses 2.4.2.2 and 2.4.2.3 (PCR timing
//! model), 2.4.3 (packet and adaptation field), 2.4.3.3 (continuity and
//! duplicates), 2.4.4 (PAT, PMT, CAT), 2.7.2 (PCR frequency); ETSI EN 300 468
//! §5.2.3 (SDT), §5.2.4 (EIT identity fields), §5.1.4 (section repetition);
//! ETSI TS 101 154 clause 4.1.5 (PCR repetition) and 4.1.7 (PSI repetition);
//! ETSI TR 101 290 indicator 2.3b through `mpeg_ts::pcr`. The PCR model is
//! transcribed at `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod config;
mod error;
mod input;
mod out;
mod pidmap;
mod pidwalk;
pub(crate) mod preset_units;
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

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/BEHAVIOUR.md")]
    pub mod behaviour {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CLI.md")]
    pub mod cli {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/GAPS.md")]
    pub mod gaps {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/LIMITS-AND-PACING.md")]
    pub mod limits_and_pacing {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/VERIFICATION.md")]
    pub mod verification {}
}
