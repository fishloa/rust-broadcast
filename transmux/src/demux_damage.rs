//! The one place a streaming demuxer applies the caller's damage policy.
//!
//! Every best-effort demuxer publishes what it skipped as a
//! [`DemuxEvent::Damage`] (`broadcast_core::damage::Damage`). This module holds
//! the single helper that lets a caller stop on those reports: a demuxer records
//! the length of its event queue before it starts work and hands the events
//! added since to [`admit_new`], which returns the typed
//! [`DamageError`](broadcast_core::damage::DamageError) of the first report the
//! policy refuses.

use alloc::collections::VecDeque;
use broadcast_core::damage::{DamageError, DamagePolicy};

use crate::ir::DemuxEvent;

/// Apply `policy` to every damage report queued at or after `from`.
///
/// The reports stay in the queue: a demuxer that stops returns the error and
/// its events are discarded with it, and one that continues has already queued
/// the report for its caller. `from` is the queue length before the work, so a
/// demuxer never re-admits a report it already published.
///
/// # Errors
/// The first report whose [`DamagePolicy`] decision is `Disposition::Fail`, as
/// the demuxer's own error type (`crate::Error::Damage`, `FlvError::Damage`).
pub(crate) fn admit_new<E: From<DamageError>>(
    events: &VecDeque<DemuxEvent>,
    policy: &DamagePolicy,
    from: usize,
) -> Result<(), E> {
    for event in events.iter().skip(from) {
        if let DemuxEvent::Damage(damage) = event {
            policy.admit(damage.clone())?;
        }
    }
    Ok(())
}

/// What a streaming demuxer does with an access unit that lost packets (a
/// continuity gap inside it) or ended short of its declared length.
///
/// Distinct from [`DamagePolicy`], which decides what a *report* means (log or
/// fail): this decides what becomes of the *unit*. One value governs live
/// packets and packets held from before their PMT alike. A scrambled packet is
/// dropped and reported under both.
///
/// Under the default [`UnitLossPolicy::Drop`] the packet's continuity is
/// handed to [`mpeg_pes::PesAssembler`], which discards the unit a continuity
/// gap caught (ISO/IEC 13818-1 §2.4.3.3) and the unit a later
/// `payload_unit_start` found short of its `PES_packet_length`; neither is
/// ever delivered. [`UnitLossPolicy::DeliverFlagged`] opts out of the gap
/// discard so a unit whose bytes can still complete is delivered with its
/// damage flagged, and delivers the unit the reassembler hands out with its
/// damage known (an unbounded PES closed by a gap'd `payload_unit_start`
/// after a full payload packet) with
/// [`SampleFlags::damaged`](crate::SampleFlags::damaged) set, beside a
/// `MediaUnitDamaged` report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum UnitLossPolicy {
    /// Drop the unit and report it as dropped.
    #[default]
    Drop,
    /// Deliver the unit with [`SampleFlags::damaged`](crate::SampleFlags::damaged)
    /// set, beside a `MediaUnitDamaged` report.
    DeliverFlagged,
}

impl UnitLossPolicy {
    /// The short label.
    pub fn name(&self) -> &'static str {
        match self {
            UnitLossPolicy::Drop => "drop",
            UnitLossPolicy::DeliverFlagged => "deliver-flagged",
        }
    }
}

broadcast_core::impl_spec_display!(UnitLossPolicy);

impl core::str::FromStr for UnitLossPolicy {
    type Err = alloc::string::String;

    fn from_str(text: &str) -> core::result::Result<Self, Self::Err> {
        [Self::Drop, Self::DeliverFlagged]
            .into_iter()
            .find(|policy| policy.name() == text)
            .ok_or_else(|| alloc::format!("expected `drop` or `deliver-flagged`, found `{text}`"))
    }
}
