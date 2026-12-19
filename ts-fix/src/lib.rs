//! MPEG-2 Transport Stream conditioning (ITU-T H.222.0 / ISO/IEC 13818-1
//! §2.4): a streaming engine that takes 188-byte packets in and hands repaired
//! packets out, plus the `ts-fix` command-line tool built on it. It repairs
//! continuity counters, filters PIDs or extracts one programme, regenerates the
//! PAT, restamps or flags PCR, re-authors subtitle/teletext/data PES PTS that
//! run on a foreign clock onto the programme PCR, and drops or pads null
//! packets. ETSI TR 101 290
//! §5.2.2 indicator 2.3b supplies the PCR-break threshold, reused from
//! `dvb-conformance` rather than re-derived.
//!
//! It builds on `mpeg-ts`, `dvb-si`, `dvb-conformance`, `broadcast-common` and
//! `broadcast-core`. Every operation is opt-in; with none configured the engine
//! is an identity pass-through, and the engine applies the operations in its own
//! canonical order whatever order you register them in. Samples are opaque: it
//! never decodes a codec bitstream, descrambles, or remuxes between containers
//! (see `transmux`). The library is `no_std` + `alloc` without the `std`
//! feature.
//!
//! # Quickstart
//!
//! Renumber the continuity counters of a PID whose counter jumps:
//!
//! ```rust
//! use ts_fix::TsFix;
//!
//! let mut input = Vec::new();
//! for (index, counter) in [0u8, 5, 9].into_iter().enumerate() {
//!     let mut packet = [index as u8; 188];
//!     packet[..4].copy_from_slice(&[0x47, 0x01, 0x00, 0x10 | counter]);
//!     input.extend_from_slice(&packet);
//! }
//!
//! let mut engine = TsFix::builder().repair_continuity().build()?;
//! let mut output = Vec::new();
//! for packet in input.chunks_exact(188) {
//!     engine.push(packet, |repaired| output.extend_from_slice(repaired))?;
//! }
//! engine.finish(|repaired| output.extend_from_slice(repaired));
//!
//! let counters: Vec<u8> = output.chunks_exact(188).map(|p| p[3] & 0x0F).collect();
//! assert_eq!(counters, [0, 1, 2]);
//! # Ok::<(), ts_fix::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Repair continuity counters: [`TsFixBuilder::repair_continuity`],
//!   `examples/repair_continuity.rs`.
//! - Extract one programme from a multiplex: [`PidFilter::service`] through
//!   [`TsFixBuilder::filter_pids`], `examples/extract_service.rs`.
//! - Keep an explicit set of PIDs: [`PidFilter::keep`], no example yet (the
//!   `--keep-pids` flag of the CLI does the same).
//! - Rebuild the PAT after a filter: [`TsFixBuilder::regen_psi`],
//!   `examples/condition_stream.rs`.
//! - Restamp PCR onto a continuous timeline: [`PcrRestamp::interpolate`]
//!   through [`TsFixBuilder::restamp_pcr`], `examples/condition_stream.rs`;
//!   [`PcrRestamp::from_bitrate`] for a known constant bitrate has no example
//!   yet.
//! - Flag genuine PCR breaks without rewriting any timestamp:
//!   [`TsFixBuilder::honor_pcr_discontinuity`], `examples/condition_stream.rs`.
//! - Put subtitle/teletext/VBI/private-data PES whose PTS run on a foreign
//!   clock back onto the programme PCR: [`ForeignPtsRestamp`] standalone per
//!   packet (`observe` + [`PtsRewrite::apply`], or `process` in place) or as a
//!   [`TsFixBuilder::restamp_foreign_pts`] op; every bound is the caller's
//!   ([`ForeignPtsBounds`]).
//! - Drop null packets: [`Stuffing::drop_nulls`] through
//!   [`TsFixBuilder::stuffing`], `examples/condition_stream.rs`; padding to a
//!   rate with [`Stuffing::pad_to`] has no example yet.
//! - Condition a file from the shell: the `ts-fix` binary (`cli` feature), for
//!   example `ts-fix --input in.ts --output out.ts --repair-continuity
//!   --drop-nulls`; `ts-fix --help` lists `--keep-pids`, `--service`,
//!   `--regen-psi`, `--restamp-pcr-interpolate`, `--restamp-pcr-bitrate`,
//!   `--honor-pcr-discontinuity` and `--pad-to`.
//!
//! # Modules
//!
//! The engine is [`TsFix`] and its [`TsFixBuilder`], with the per-operation
//! configuration types [`PidFilter`], [`PcrRestamp`], [`ForeignPtsRestamp`] and
//! [`Stuffing`] at the crate root.
//!
//! - [`error`]: the typed [`Error`] returned by building and pushing.
//!
//! # Feature flags
//!
//! - `std` (default): forwards `std` to the sibling crates and `thiserror`;
//!   off gives `no_std` + `alloc`.
//! - `cli` (default): the `ts-fix` binary (`clap`); implies `std`.
//!
//! # Spec citations
//!
//! ITU-T H.222.0 / ISO/IEC 13818-1 §2.4.3.2 (packet), §2.4.3.3 (continuity
//! counter and legal duplicates), §2.4.3.4 and §2.4.3.5 (adaptation field,
//! PCR, `discontinuity_indicator`), §2.4.4 (PSI, PAT regeneration), §2.6.16
//! (CA descriptor); ETSI TR 101 290 V1.4.1 §5.2.2 Table 5.0b indicator 2.3b.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod error;

mod engine;
mod ops;

use ops::OpKind;

pub use error::Error;
pub use ops::foreign_pts::{
    ForeignPtsBounds, ForeignPtsEvent, ForeignPtsRestamp, PtsRewrite, RelearnReason,
    UnrewritableReason,
};
pub use ops::pcr_restamp::PcrRestamp;
pub use ops::pid_filter::PidFilter;
pub use ops::stuffing::Stuffing;

/// A repair / remux engine for MPEG-2 TS byte streams.
///
/// Constructed via [`TsFix::builder`] → [`TsFixBuilder::build`].
///
/// Feed 188-byte TS packets one at a time with [`push`](TsFix::push); call
/// [`finish`](TsFix::finish) at end-of-stream to flush any buffered state.
pub struct TsFix {
    engine: engine::Engine,
}

impl TsFix {
    /// Create a new builder for configuring a [`TsFix`] engine.
    pub fn builder() -> TsFixBuilder {
        TsFixBuilder::new()
    }

    /// Feed one 188-byte TS packet into the engine.
    ///
    /// `out` is called once per emitted packet (may be called zero or more times
    /// if an op suppresses or multiplies packets).
    ///
    /// Returns `Err` if `packet` is not exactly 188 bytes or lacks the `0x47`
    /// sync byte (ISO/IEC 13818-1 §2.4.3.2).
    pub fn push(&mut self, packet: &[u8], out: impl FnMut(&[u8])) -> Result<(), Error> {
        self.engine.push(packet, out)
    }

    /// Drain the damage reports accumulated so far.
    ///
    /// A PMT the dvb-si serializer refuses exceeds the H.222.0 PSI cap; it is
    /// reported here instead of being dropped silently.
    #[must_use]
    pub fn take_damage(&mut self) -> alloc::vec::Vec<broadcast_core::damage::Damage> {
        self.engine.take_damage()
    }

    /// Flush any internally buffered state at end-of-stream.
    ///
    /// Must be called after the last [`push`](TsFix::push) to ensure that
    /// buffering operations (e.g. PCR interpolation) emit their final packets.
    pub fn finish(&mut self, out: impl FnMut(&[u8])) {
        self.engine.finish(out);
    }
}

/// Builder for [`TsFix`].
///
/// Each repair operation is opt-in via a dedicated method.  Methods that
/// correspond to later tasks are listed here for documentation purposes but will
/// be implemented in subsequent releases — attempting to call them will cause a
/// compile error until they ship.
///
/// # Forward-compat guarantee
///
/// Adding a new builder method in v0.2/v0.3 is an additive change.  Callers who
/// construct `TsFix::builder().build()?` (with no additional methods) will
/// compile and behave identically across versions.
pub struct TsFixBuilder {
    /// Ops paired with their `OpKind` for canonical ordering at `build()` time.
    ops: alloc::vec::Vec<(OpKind, ops::BoxedOp)>,
    invalid: Option<Error>,
}

impl TsFixBuilder {
    fn new() -> Self {
        Self {
            ops: alloc::vec::Vec::new(),
            invalid: None,
        }
    }

    /// Build the configured engine.
    ///
    /// When no operations have been registered the engine is an **identity
    /// pass-through**: every packet is emitted unchanged.
    ///
    /// The engine applies operations in the canonical ordering:
    /// filter_pids → regen_psi → repair_continuity → stuffing → restamp_pcr →
    /// restamp_foreign_pts → honor_pcr_discontinuity. Stuffing runs first so the PCRs describe the
    /// byte positions of the packets actually emitted. The `build()` method sorts ops by
    /// this order regardless of the order in which builder methods were
    /// called.
    pub fn build(mut self) -> Result<TsFix, Error> {
        if let Some(err) = self.invalid {
            return Err(err);
        }

        // If no ops were configured, install the identity no-op so the engine
        // always has something to call.  This keeps `engine::Engine::push`
        // simple and ensures zero-op builds are provably correct.
        if self.ops.is_empty() {
            self.ops = alloc::vec![(OpKind::Identity, alloc::boxed::Box::new(ops::IdentityOp))];
        }

        self.ops.sort_by_key(|(kind, _)| *kind);
        let ops: alloc::vec::Vec<ops::BoxedOp> = self.ops.into_iter().map(|(_, op)| op).collect();

        Ok(TsFix {
            engine: engine::Engine::new(ops),
        })
    }

    /// Enable continuity counter repair.
    ///
    /// Renumbers the 4-bit `continuity_counter` per PID to a correct monotonic
    /// sequence (mod 16), respecting the ISO/IEC 13818-1 §2.4.3.3 rule that the
    /// counter increments **only** on payload-bearing packets.
    pub fn repair_continuity(mut self) -> Self {
        self.ops.push((
            OpKind::Continuity,
            alloc::boxed::Box::new(ops::continuity::ContinuityOp::new()),
        ));
        self
    }

    /// Enable PID filtering / service extraction.
    ///
    /// Two modes:
    ///
    /// - [`PidFilter::keep`] — pass only packets whose PID is in the supplied
    ///   set.  PAT PID 0x0000 is always implicitly included.
    /// - [`PidFilter::service`] — observe the live PAT/PMT and keep exactly
    ///   the PIDs that belong to the given program_number
    ///   (PAT + PMT PID + PCR PID + all ES PIDs); everything else is dropped.
    ///
    /// # Example — extract service 1 from a multi-program mux
    ///
    /// ```rust,no_run
    /// use ts_fix::{TsFix, PidFilter};
    ///
    /// let mut engine = TsFix::builder()
    ///     .filter_pids(PidFilter::service(1))
    ///     .build()
    ///     .unwrap();
    /// ```
    pub fn filter_pids(mut self, cfg: PidFilter) -> Self {
        self.ops.push((
            OpKind::PidFilter,
            alloc::boxed::Box::new(ops::pid_filter::PidFilterOp::new(cfg)),
        ));
        self
    }

    /// Enable PAT/PMT regeneration.
    ///
    /// Rebuilds the Program Association Table (PAT) to be consistent with the
    /// actual programs present in the stream output. This is particularly useful
    /// after [`filter_pids`](Self::filter_pids) to ensure the PAT lists only the
    /// programs that survived the filter.
    ///
    /// The engine observes PAT sections as packets pass through, collecting the
    /// program → PMT PID mappings. The regenerated PAT listing exactly the
    /// observed programs replaces the original PAT in position as it passes; if
    /// the input carries no PAT slot at all, one is emitted as soon as the
    /// program mapping is complete, or at end-of-stream as a fallback. If a
    /// filter dropped every PMT, a program-less PAT (ITU-T H.222.0 Table 2-30
    /// allows an empty program loop) is emitted at end-of-stream instead of
    /// no PAT at all.
    ///
    /// # Example — filter to one service, then regenerate PAT
    ///
    /// ```rust,no_run
    /// use ts_fix::{TsFix, PidFilter};
    ///
    /// let mut engine = TsFix::builder()
    ///     .filter_pids(PidFilter::service(1))
    ///     .regen_psi()
    ///     .build()
    ///     .unwrap();
    /// ```
    pub fn regen_psi(mut self) -> Self {
        self.ops.push((
            OpKind::PsiRegen,
            alloc::boxed::Box::new(ops::psi_regen::PsiRegenOp::new()),
        ));
        self
    }

    /// Enable PCR restamping.
    ///
    /// Recomputes the 42-bit Program Clock Reference on the PCR PID using a
    /// timing model (ISO/IEC 13818-1 §2.4.3.5). Two modes:
    ///
    /// - [`PcrRestamp::interpolate`] — interpolate PCRs between observed anchors.
    /// - [`PcrRestamp::from_bitrate`] — recompute from a fixed bitrate.
    ///
    /// PCR values are written in-place via mpeg-ts editors; the adaptation field
    /// layout is preserved.
    ///
    /// # Example — restore a plausible PCR timeline
    ///
    /// ```rust,no_run
    /// use ts_fix::{TsFix, PcrRestamp};
    ///
    /// let mut engine = TsFix::builder()
    ///     .restamp_pcr(PcrRestamp::interpolate())
    ///     .build()
    ///     .unwrap();
    /// ```
    pub fn restamp_pcr(mut self, cfg: PcrRestamp) -> Self {
        self.ops.push((
            OpKind::PcrRestamp,
            alloc::boxed::Box::new(ops::pcr_restamp::PcrRestampOp::new(cfg)),
        ));
        self
    }

    /// Enable PCR-discontinuity **honor** mode (#562).
    ///
    /// The alternative to [`restamp_pcr`](Self::restamp_pcr): leaves every
    /// timestamp byte — including the PCR field itself — untouched, and
    /// instead sets `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5) on
    /// packets where a genuine, unflagged PCR break exists.
    ///
    /// "Genuine, unflagged" means the PCR delta exceeds the ETSI TR 101 290
    /// v1.4.1 §5.2.2 Table 5.0b indicator 2.3b
    /// (`PCR_discontinuity_indicator_error`) threshold with
    /// `discontinuity_indicator == 0` — reused verbatim from
    /// [`dvb_conformance::ConformanceMonitor`], never re-derived here. A
    /// packet that already carries `discontinuity_indicator == 1` is a legal
    /// break and is left alone.
    ///
    /// # Example — flag genuine PCR defects without rewriting values
    ///
    /// ```rust,no_run
    /// use ts_fix::TsFix;
    ///
    /// let mut engine = TsFix::builder()
    ///     .honor_pcr_discontinuity()
    ///     .build()
    ///     .unwrap();
    /// ```
    pub fn honor_pcr_discontinuity(mut self) -> Self {
        self.ops.push((
            OpKind::PcrHonor,
            alloc::boxed::Box::new(ops::pcr_honor::PcrHonorOp::new()),
        ));
        self
    }

    /// Enable foreign-clock PES PTS repair (#5083).
    ///
    /// Subtitles, teletext, VBI and private-data PES whose inserter stamped
    /// its PTS on a clock never set to the programme's are put back onto the
    /// programme PCR: see [`ForeignPtsRestamp`]. Every bound is the caller's
    /// ([`ForeignPtsBounds`]).
    pub fn restamp_foreign_pts(mut self, bounds: ForeignPtsBounds) -> Self {
        self.ops.push((
            OpKind::ForeignPts,
            alloc::boxed::Box::new(ops::foreign_pts::ForeignPtsOp::new(bounds)),
        ));
        self
    }

    /// Enable null packet stuffing or drop.
    ///
    /// Two modes:
    ///
    /// - [`Stuffing::drop_nulls`] — strip all null packets (PID 0x1FFF)
    ///   from the output.
    /// - [`Stuffing::pad_to`] — insert null packets to reach a target
    ///   packet rate (e.g. `pad_to(2.0)` doubles the output packet count).
    ///
    /// # Example — drop all null packets
    ///
    /// ```rust,no_run
    /// use ts_fix::{TsFix, Stuffing};
    ///
    /// let mut engine = TsFix::builder()
    ///     .stuffing(Stuffing::drop_nulls())
    ///     .build()
    ///     .unwrap();
    /// ```
    pub fn stuffing(mut self, cfg: Stuffing) -> Self {
        if let Err(err) = cfg.validate() {
            self.invalid.get_or_insert(err);
        }
        self.ops.push((
            OpKind::Stuffing,
            alloc::boxed::Box::new(ops::stuffing::StuffingOp::new(cfg)),
        ));
        self
    }
}
