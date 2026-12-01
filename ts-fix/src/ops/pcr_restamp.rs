//! PCR restamp operation.
//!
//! Recomputes the 42-bit Program Clock Reference, **per PCR PID**, using a
//! timing model based on bitrate (robust repair) or interpolation between
//! observed PCRs (best-effort smoothing). A transport stream may carry several
//! programs, each with its own PCR PID; every PCR PID is restamped
//! independently from its own anchor.
//!
//! # Discontinuity re-anchor (ITU-T H.222.0 §2.4.3.5)
//!
//! When a packet on a PCR_PID has adaptation-field
//! [`discontinuity_indicator == 1`], it signals a **system-time-base
//! discontinuity**: the next PCR on that PID samples a new clock. The restamp
//! MUST NOT interpolate or smooth across this boundary — it resets that PID's
//! anchor to the observed PCR, so the two segments are restamped independently
//! from their own bases.
//!
//! # Genuine, unflagged discontinuities (#562)
//!
//! A break with **no** `discontinuity_indicator` is not a legal re-anchor
//! point — it is the defect this operation exists to fix. `Interpolate` mode
//! classifies every observed forward jump using
//! [`mpeg_ts::pcr::PcrDiscDetector`] (which reuses
//! `dvb_conformance::ConformanceMonitor`'s ETSI TR 101 290 §5.2.2 indicator
//! 2.3b check — the 100 ms threshold is never re-derived here). A jump that
//! trips 2.3b is **not** adopted as a sane observation; the PID's anchor is
//! permanently "frozen" onto its pre-break rate from that point on (every
//! later value is still on the same unflagged, jumped clock and would
//! otherwise look like just another sane forward step one packet later), so
//! the restamped PCR stays on one continuous timeline across — and past —
//! the break. Only a legal flagged discontinuity un-freezes a PID (it
//! replaces the anchor outright). `FromBitrate` mode already ignores
//! observed values outside of flagged re-anchors, so it ships this same
//! guarantee for free. See `ts-fix/src/ops/pcr_honor.rs` for the alternative
//! **honor** repair, which flags such a break instead of rewriting it.
//!
//! # PCR 33-bit base wrap
//!
//! The PCR is a 42-bit field: 33-bit base (90 kHz) × 300 + 9-bit extension,
//! so the full 27 MHz value wraps at `2^33 × 300` (PCR\_27MHZ\_MODULUS).
//! The Interpolate mode handles a legal wrap (where the raw observed value
//! appears to decrease) via modular forward-distance comparison. All computed
//! values are reduced modulo `PCR_27MHZ_MODULUS` so they wrap at the PCR
//! boundary rather than the u64 boundary.
//!
//! # Forward-compat note
//!
//! The PCR is set **in-place** via [`mpeg_ts::OwnedTsPacket::set_pcr`], which
//! overwrites the existing 6-byte field without re-serialising the adaptation
//! field (so length/stuffing are preserved). The shared
//! [`crate::ops::TimingContext`] in `StreamModel` is the forward-compat carrier
//! that v0.2's PTS/DTS-wrap op will reuse; PCR's per-PID anchors are local to
//! this op.
//!
//! # SCTE-35 splice PTS is intentionally NOT adjusted (#417)
//!
//! A SCTE-35 `splice_time.pts_time` (and `pts_adjustment`) is a **PTS** on the
//! program's 90 kHz **presentation** clock — the same timeline as the PES
//! `PTS`/`DTS`. The **PCR** is the independent transport-layer clock reference.
//! This op restamps only the PCR PID; it does **not** rewrite PES `PTS`/`DTS`, so
//! the presentation timeline is unchanged and the cue stays aligned to the media.
//! Shifting `splice_time.pts_time` by the PCR delta would therefore *desync* the
//! cue from the (unchanged) PES PTS. So SCTE-35 cues are left byte-identical
//! through a PCR restamp (see `tests/it/scte35_preserve.rs`). A splice-PTS
//! adjustment becomes correct only once a PES-PTS-rebase op exists (the v0.2
//! PTS/DTS-wrap op), at which point the cue would shift by the *same* PES-PTS delta.
//!
//! # Spec
//!
//! ISO/IEC 13818-1 (= ITU-T H.222.0) §2.4.3.5 (PCR semantics). PCR is
//! **per-program**: the PMT names a `PCR_PID` per program (§2.4.4.9), and
//! §2.7.2 requires the PCRs on "the PCR_PID **for each program**" — so a
//! multi-program TS carries multiple PCR PIDs, which is why this op anchors
//! and restamps each PCR PID independently.

use alloc::collections::BTreeMap;

use mpeg_ts::owned::OwnedTsPacket;
use mpeg_ts::ts::{Pcr, TS_PACKET_SIZE, TsPacket};

use crate::ops::{Op, StreamModel};
use dvb_conformance::rules::PCR_DISCONTINUITY_LIMIT;
use mpeg_ts::pcr::PcrDiscDetector;

/// 27 MHz PCR wrap period (33-bit base × 300, ISO/IEC 13818-1 §2.4.3.5).
use broadcast_common::clock33::{PCR_WRAP_27MHZ as PCR_27MHZ_MODULUS, pcr_forward_distance};

/// PCR restamp mode.
///
/// `#[non_exhaustive]` — new modes (e.g. `from_external_clock`) may be added
/// in future releases without a breaking change.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum PcrRestamp {
    /// Interpolate PCRs from each PID's first anchor + observed inter-PCR rate
    /// (best-effort smoothing of jitter; preserves observed values where sane).
    Interpolate,
    /// Recompute PCRs from a fixed bitrate (bits per second), per PID:
    /// `PCR = anchor + (packets_since_anchor × 188 × 8 / bitrate) × 27_000_000`.
    /// Robust against corrupted PCR values (ignores the observed value).
    FromBitrate {
        /// Bitrate in bits per second.
        bps: u64,
    },
}

impl PcrRestamp {
    /// Interpolate PCRs from each PID's anchor + observed rate (jitter smoothing).
    ///
    /// # Example
    /// ```
    /// use ts_fix::PcrRestamp;
    /// let cfg = PcrRestamp::interpolate();
    /// ```
    pub fn interpolate() -> Self {
        Self::Interpolate
    }

    /// Recompute PCRs from a fixed bitrate (bits/second) — robust repair.
    ///
    /// # Example
    /// ```
    /// use ts_fix::PcrRestamp;
    /// let cfg = PcrRestamp::from_bitrate(27_000_000);
    /// ```
    pub fn from_bitrate(bps: u64) -> Self {
        Self::FromBitrate { bps }
    }
}

/// Per-PID PCR anchor + running rate (in 27 MHz ticks per TS packet).
#[derive(Clone, Copy)]
struct Anchor {
    /// 27 MHz value of the first PCR seen on this PID (preserved).
    anchor_27mhz: u64,
    /// `packet_count` at the anchor.
    anchor_pkt: u64,
    /// Last monotonic observation: (packet_count, 27 MHz) — for Interpolate rate.
    last_obs_pkt: u64,
    last_obs_27mhz: u64,
    /// Unwrapped 27 MHz ticks from the anchor to the last monotonic
    /// observation: the sum of every adopted forward step. Kept as a running
    /// total, not re-derived as a modular forward distance between the two
    /// endpoints, because that distance aliases once the window outgrows one
    /// PCR wrap (`PCR_27MHZ_MODULUS`, ~26.5 h) and the extrapolation rate
    /// would then be wrong by a whole modulus.
    span_ticks: u128,
    /// #562: once `Interpolate` mode has hit a genuine, unflagged
    /// discontinuity on this PID, it is permanently "frozen" onto the
    /// pre-break rate — every later observation is on the (still unflagged)
    /// post-break clock and must never be re-adopted, or the output would
    /// carry the exact same jump one packet later. Cleared only by a legal
    /// flagged discontinuity, which replaces this `Anchor` outright.
    frozen: bool,
}

/// PCR restamp operation — restamps every PCR PID independently.
pub(crate) struct PcrRestampOp {
    anchors: BTreeMap<u16, Anchor>,
    mode: PcrRestamp,
    /// TR 101 290 §5.2.2 indicator 2.3b classifier (#562) — tells
    /// `Interpolate` mode whether an observed forward jump is a genuine,
    /// unflagged discontinuity (must NOT be adopted as a "sane" observation)
    /// rather than normal jitter or a legal 33-bit base wrap.
    disc_detector: PcrDiscDetector,
    /// This op's OWN count of packets it has processed (W-TF-1) — distinct
    /// from `model.packet_count`, which counts packets at engine entry,
    /// *before* any earlier op in the canonical pipeline
    /// (`filter_pids → regen_psi → repair_continuity → stuffing →
    /// restamp_pcr`) has run. A packet `filter_pids` drops never reaches this
    /// op, so `model.packet_count` overcounts relative to the position this
    /// op's output actually occupies; this op's own tally does not.
    packets_seen: u64,
}

/// Bits carried in one 188-byte TS packet — the numerator of the
/// ticks-per-packet rate at a given bitrate (`188 × 8 × 27_000_000 / bps`).
const TICKS_NUM: u128 = 188 * 8 * (broadcast_common::clock33::PCR_HZ as u128);

/// Largest forward PCR distance that is unambiguous: beyond half the wrap the
/// nearer direction is backwards.
const PCR_27MHZ_MAX_FORWARD: u64 = PCR_27MHZ_MODULUS / 2;

impl PcrRestampOp {
    pub(crate) fn new(mode: PcrRestamp) -> Self {
        Self {
            anchors: BTreeMap::new(),
            mode,
            disc_detector: PcrDiscDetector::new(PCR_DISCONTINUITY_LIMIT),
            packets_seen: 0,
        }
    }

    /// Exact 27 MHz ticks elapsed over `delta` packets at `bps` (W-TF-1):
    /// `TICKS_NUM * delta / bps`, computed once in `u128` over the whole
    /// span rather than as `delta` copies of an already-truncated
    /// per-packet rate (which lost ~200 ppm at 20 Mbit/s and accumulated
    /// linearly with stream length; ISO/IEC 13818-1 §2.4.2.1 bounds the
    /// system clock at ±30 ppm). Stays in `u128` — the caller reduces modulo
    /// [`PCR_27MHZ_MODULUS`] before narrowing back to `u64`.
    fn exact_ticks_u128(bps: u64, delta: u64) -> u128 {
        if bps == 0 {
            return u128::from(delta); // degenerate: 1 tick/packet, same as before
        }
        TICKS_NUM * u128::from(delta) / u128::from(bps)
    }

    /// `(anchor + ticks) % PCR_27MHZ_MODULUS`, entirely in `u128` so the add
    /// itself cannot overflow before the reduction (W-TF-1).
    fn wrap_add(anchor_27mhz: u64, ticks: u128) -> u64 {
        ((u128::from(anchor_27mhz) + ticks) % u128::from(PCR_27MHZ_MODULUS)) as u64
    }

    /// Read `(pid, pcr, discontinuity)` if this packet carries a PCR.
    ///
    /// `discontinuity` is `true` when `discontinuity_indicator == 1` in the
    /// adaptation field (ITU-T H.222.0 §2.4.3.5).
    fn read_pcr(packet: &[u8]) -> Option<(u16, Pcr, bool)> {
        let pkt = TsPacket::parse(packet).ok()?;
        let af = pkt.adaptation_field().and_then(|r| r.ok())?;
        let pcr = af.pcr?;
        Some((pkt.header.pid.value(), pcr, af.discontinuity_indicator))
    }
}

impl Op for PcrRestampOp {
    fn process(&mut self, packet: &[u8], model: &mut StreamModel, out: &mut dyn FnMut(&[u8])) {
        // This op's own packet tally (W-TF-1) — see the field doc on
        // `packets_seen` for why this, and not `model.packet_count`, is the
        // right "packets since anchor" clock.
        self.packets_seen += 1;
        if packet.len() != TS_PACKET_SIZE {
            out(packet);
            return;
        }
        let Some((pid, current, discontinuity)) = Self::read_pcr(packet) else {
            out(packet);
            return;
        };
        let now = self.packets_seen;

        // TR 101 290 §5.2.2 indicator 2.3b classifier (#562): feed the
        // ORIGINAL observed PCR through the shared conformance detector on
        // every path so its per-PID PCR state tracks the true input
        // timeline. Only `Interpolate` mode consults the verdict below — a
        // `discontinuity`-flagged packet never raises 2.3b (it only fires
        // when `discontinuity_indicator == 0`), so this call is a no-op for
        // that branch.
        let is_genuine_unflagged_break = self.disc_detector.feed(packet).is_some();

        // System-time-base discontinuity (§2.4.3.5): re-anchor this PID to the
        // current observed PCR. The discontinuity packet itself passes through
        // unchanged (its discontinuity_indicator is in the AF flags byte, not
        // touched by set_pcr).
        if discontinuity {
            let a = Anchor {
                anchor_27mhz: current.as_27mhz(),
                anchor_pkt: now,
                last_obs_pkt: now,
                last_obs_27mhz: current.as_27mhz(),
                span_ticks: 0,
                frozen: false,
            };
            self.anchors.insert(pid, a);
            model.timing.has_anchor = true;
            model.timing.clock_27mhz = current.as_27mhz();
            out(packet);
            return;
        }

        let Some(anchor) = self.anchors.get_mut(&pid) else {
            let a = Anchor {
                anchor_27mhz: current.as_27mhz(),
                anchor_pkt: now,
                last_obs_pkt: now,
                last_obs_27mhz: current.as_27mhz(),
                span_ticks: 0,
                frozen: false,
            };
            self.anchors.insert(pid, a);
            // Mark the shared timing context as anchored (forward-compat for v0.2).
            model.timing.has_anchor = true;
            model.timing.clock_27mhz = current.as_27mhz();
            out(packet);
            return;
        };

        let new_27mhz = match &self.mode {
            PcrRestamp::FromBitrate { bps } => {
                let delta = now.saturating_sub(anchor.anchor_pkt);
                let ticks = Self::exact_ticks_u128(*bps, delta);
                Self::wrap_add(anchor.anchor_27mhz, ticks)
            }
            PcrRestamp::Interpolate => {
                // Derive the rate from the last monotonic observation on this PID.
                let obs = current.as_27mhz();
                let pkt_delta = now.saturating_sub(anchor.last_obs_pkt);
                // Wrap-aware forward-distance check.  On a 33-bit PCR base wrap
                // the raw `obs` is smaller than `last_obs_27mhz`, but the forward
                // distance modulo the PCR modulus is a small positive step.
                let fwd = pcr_forward_distance(anchor.last_obs_27mhz, obs);
                // #562: a genuine, unflagged discontinuity (TR 101 290 §5.2.2
                // indicator 2.3b) is a forward jump too, but it must NOT be
                // adopted as a "sane" observation — that would carry the
                // defect straight into the restamped output. Once one is seen
                // on this PID, `frozen` stays set: every later observation is
                // still on the (still unflagged) post-break clock relative to
                // the pre-break anchor, so it would look like just another
                // "sane forward jump" one packet later and re-introduce the
                // exact same break. Freezing keeps the PID on the pre-break
                // rate indefinitely — one continuous timeline across (and
                // past) the break — until a legal flagged discontinuity
                // replaces the anchor outright.
                if is_genuine_unflagged_break {
                    anchor.frozen = true;
                }
                if !anchor.frozen && fwd > 0 && fwd < PCR_27MHZ_MAX_FORWARD && pkt_delta > 0 {
                    // Sane forward observation (possibly across a wrap): trust it,
                    // advance the anchor's observation window.
                    anchor.last_obs_pkt = now;
                    anchor.last_obs_27mhz = obs;
                    anchor.span_ticks += u128::from(fwd);
                    obs
                } else {
                    // Frozen, or a non-monotonic/corrupt observation: recompute
                    // from the anchor using the last known (pre-break) rate.
                    let span_pkt = anchor.last_obs_pkt.saturating_sub(anchor.anchor_pkt).max(1);
                    // The anchor->last-observation span is the running unwrapped
                    // total (`Anchor::span_ticks`): a modular forward distance
                    // between the endpoints (W-TF-1) is right only while the
                    // window is shorter than one PCR wrap, and a long clean run
                    // followed by a corrupt packet would extrapolate from an
                    // aliased rate.
                    let span_ticks = anchor.span_ticks;
                    let delta = now.saturating_sub(anchor.anchor_pkt);
                    // Exact rational rate (span_ticks / span_pkt) applied to
                    // the whole `delta` in one `u128` division, rather than a
                    // per-packet-truncated rate compounded `delta` times
                    // (up to ~500 ppm at 20 Mbit/s, growing with span length).
                    let ticks = (span_ticks * u128::from(delta)) / u128::from(span_pkt);
                    Self::wrap_add(anchor.anchor_27mhz, ticks)
                }
            }
        };

        let mut buf = [0u8; TS_PACKET_SIZE];
        buf.copy_from_slice(packet);
        // `wrap_add` reduces modulo the 27 MHz modulus, so the value is always
        // a valid clock reading.
        let Ok(pcr) = Pcr::from_27mhz(new_27mhz) else {
            out(packet);
            return;
        };
        if OwnedTsPacket::set_pcr(&mut buf, pcr).is_ok() {
            out(&buf);
        } else {
            out(packet);
        }
    }

    fn flush(&mut self, _model: &mut StreamModel, _out: &mut dyn FnMut(&[u8])) {
        // PCR restamp is stateless across packets beyond its per-PID anchors;
        // nothing is buffered, so there is nothing to flush.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adaptation-field-only packet on PID 0x100 carrying a PCR.
    fn pcr_packet() -> [u8; TS_PACKET_SIZE] {
        let mut b = [0xFFu8; TS_PACKET_SIZE];
        b[0] = 0x47;
        b[1] = 0x01;
        b[2] = 0x00;
        b[3] = 0x20; // adaptation field only
        b[4] = 183; // adaptation_field_length
        b[5] = 0x10; // PCR_flag
        b[6..12].fill(0);
        b
    }

    fn pcr_of(p: &[u8]) -> u64 {
        PcrRestampOp::read_pcr(p).expect("PCR packet").1.as_27mhz()
    }

    /// Extrapolating after a clean run longer than one PCR wrap
    /// (`PCR_27MHZ_MODULUS`, ~26.5 h) must keep the observed rate. The span
    /// from the first anchor to the last observation used to be a modular
    /// forward distance, which aliases by a whole modulus once the window
    /// outgrows one wrap, so the corrupt packet after the run was
    /// extrapolated from a rate ~M/N too small. The PCR is advanced 99 ms per
    /// packet (just under the 100 ms TR 101 290 2.3b threshold, so every step
    /// is a "sane" observation); one packet buffer is rewritten in place, so
    /// the ~1M-packet stream is never materialised.
    #[test]
    fn interpolate_extrapolates_correctly_after_more_than_one_pcr_wrap() {
        const STEP: u64 = 2_673_000; // 99 ms at 27 MHz
        const N: u64 = 1_000_000; // N * STEP = 2.673e12 > PCR_27MHZ_MODULUS (~2.576e12)
        const { assert!(N * STEP > PCR_27MHZ_MODULUS) };

        let mut op = PcrRestampOp::new(PcrRestamp::Interpolate);
        let mut model = StreamModel::default();
        let mut buf = pcr_packet();
        let mut last = [0u8; TS_PACKET_SIZE];

        // Packet k (0-based) observes PCR k*STEP; the first is the anchor.
        for k in 0..N {
            let obs = (k * STEP) % PCR_27MHZ_MODULUS;
            OwnedTsPacket::set_pcr(
                &mut buf,
                Pcr::from_27mhz(obs).expect("within the PCR range"),
            )
            .unwrap();
            op.process(&buf, &mut model, &mut |p| last.copy_from_slice(p));
            assert_eq!(pcr_of(&last), obs, "clean packet {k} must pass through");
        }

        // A corrupt (backwards, non-sane) observation is restamped from the
        // anchor at the observed rate: exactly N steps after the anchor.
        let corrupt = ((N - 1) * STEP % PCR_27MHZ_MODULUS + PCR_27MHZ_MODULUS - 135_000_000)
            % PCR_27MHZ_MODULUS;
        OwnedTsPacket::set_pcr(
            &mut buf,
            Pcr::from_27mhz(corrupt).expect("within the PCR range"),
        )
        .unwrap();
        op.process(&buf, &mut model, &mut |p| last.copy_from_slice(p));
        assert_eq!(pcr_of(&last), (N * STEP) % PCR_27MHZ_MODULUS);
    }
}
