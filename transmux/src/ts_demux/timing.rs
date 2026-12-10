use super::*;
/// Extend a running unwrapped timestamp by the delta to the next raw 33-bit
/// value, correcting for a single 90 kHz wrap in either direction (§2.4.3.7).
///
/// Thin alias for [`broadcast_common::clock33::unwrap_delta`] — see that
/// function's doc comment for why the wrap correction must be bidirectional
/// (a forward-only epoch counter gets a backward-reorder-across-origin case
/// wrong). Kept as a local `fn` (rather than calling the shared function
/// directly at each call site) only so [`WrapState::push`] below reads the
/// same as it always has.
pub(super) fn unwrap_ts(prev_unwrapped: i128, prev_raw: u64, raw: u64) -> i128 {
    broadcast_common::clock33::unwrap_delta(prev_unwrapped, prev_raw, raw)
}

/// The unrolled PTS of a pair whose DTS unrolled to `dts_uw`: the wrap-correct
/// signed distance from the raw DTS (ISO/IEC 13818-1 §2.4.3.7), so a pair
/// straddling 2^33 stays on the DTS's timeline instead of a modulus away.
pub(super) fn pts_on_dts(dts_uw: i128, raw_dts: u64, raw_pts: u64) -> i128 {
    dts_uw + i128::from(broadcast_common::clock33::signed_distance(raw_dts, raw_pts))
}

/// Rescale an unwrapped 90 kHz PES-clock timestamp (ISO/IEC 13818-1 §2.4.3.7)
/// into a track's own media timescale, floored (i128 math so a full 33-bit
/// anchor cannot overflow).
///
/// A **negative** unwrapped anchor is preserved, not clamped to zero. It is a
/// legitimate value: reordering (or a capture that starts mid-GOP) across the
/// 2^33 wrap boundary unwraps to a small negative absolute time, and every
/// other track kind already carries that through to `Sample::dts` verbatim —
/// clamping it only for audio (as this used to, via `.max(0) as u128`)
/// fabricated `dts = 0` for the audio track alone and desynced it from the
/// video it was muxed against.
///
/// The PES clock is always 90 kHz, but an audio track's IR timescale is its
/// **sample rate** (`TrackSpec::timescale`), and since media plane step 2c
/// `Sample::dts`/`Sample::pts` are defined to be in that track timescale — the
/// same unit as `Sample::duration`. Storing the raw 90 kHz value for an audio
/// track would make `dts` deltas (e.g. 2089) disagree with `duration` (1024
/// AAC samples), which is exactly the quantity every downstream consumer
/// (RTP packetisation, segmentation, `tfdt`) reads. For a 90 kHz track (video,
/// opaque `Data`) this is the identity.
pub(super) fn rescale_to_track(
    anchor_90k: i128,
    timescale: broadcast_core::timescale::Timescale,
) -> i64 {
    to_ticks(rescale(
        anchor_90k,
        VIDEO_TIMESCALE,
        timescale,
        Rounding::Floor,
    ))
}

/// Record one PID visited by [`StreamingTsDemux::try_promote_ready`] or by the
/// parked-bytes sum it takes, so a per-packet cost that grows with the number
/// of unresolved PIDs is measurable.
#[cfg(test)]
pub(super) fn record_promote_visit() {
    probe_counter::record_promote_visit();
}

/// Non-test build: nothing to record.
#[cfg(not(test))]
#[inline(always)]
pub(super) fn record_promote_visit() {}

/// Record one pass of a codec-config probe over an access unit.
///
/// The H.264/HEVC probes have no byte-by-byte *sync* scan — they walk the
/// access unit's NAL units with [`iter_annexb_nals`], which itself scans for
/// start codes — so a counted frame walk does not see them. This counter does,
/// making the "scan only the newest access unit" bound measurable for every
/// probe kind (r04-W47 review).
#[cfg(test)]
pub(super) fn record_probe_pass() {
    probe_counter::record();
}

/// Non-test build: nothing to record.
#[cfg(not(test))]
#[inline(always)]
pub(super) fn record_probe_pass() {}

/// Read this thread's probe total (see [`probe_counter`]).
#[cfg(test)]
pub(super) fn sync_probes() -> u64 {
    probe_counter::read()
}

/// The header walk one codec-config probe runs over `data`, every byte the
/// walk examines counted by [`probe_counter`] (the bytes it skips and the
/// header it reads), so a rescan of an accumulated backlog shows up
/// immediately rather than being absorbed by a per-pass count.
#[cfg(test)]
pub(super) fn counted_scan<T>(_data: &[u8], walk: impl FnOnce(&mut FrameScan<'_>) -> T) -> T {
    let mut count = || {
        probe_counter::record();
        core::ops::ControlFlow::Continue(())
    };
    walk(&mut FrameScan::from_probe(&mut count))
}

/// Non-test build: the walk runs unchanged, its probes going nowhere.
#[cfg(not(test))]
#[inline(always)]
pub(super) fn counted_scan<T>(_data: &[u8], walk: impl FnOnce(&mut FrameScan<'_>) -> T) -> T {
    walk(&mut FrameScan::new())
}

/// Upper bound, in bytes, on one per-PID audio carry buffer (issue #1160).
///
/// A carry only ever holds the *unfinished tail of one frame* — strictly fewer
/// bytes than that frame's own length, or a header prefix — so it is bounded by
/// the largest frame any of the framings can declare: DTS core's 14-bit
/// `FSIZE` (`FSIZE + 1` <= 16384, ETSI TS 102 114 Table 5-1), which exceeds the
/// 13-bit ADTS `aac_frame_length` (max 8191, ISO/IEC 13818-7 §6.2), E-AC-3's
/// 11-bit `frmsiz` of 16-bit words (4096) and AC-3's 3840 (Table 4.13), and the
/// MPEG audio maximum (1729, Layer II at 384 kbit/s / 32 kHz, ISO/IEC 11172-3
/// §2.4.2.3). A tail that somehow exceeds it is discarded rather than held, so
/// hostile input can never grow this buffer.
pub(super) const AUDIO_CARRY_MAX_BYTES: usize = 16_384;

/// Largest AC-4 sync frame: the 24-bit `frame_size` of the extended form (ETSI
/// TS 103 190-1 Annex G.3, transcribed in
/// `private/specs-verified/mpeg/transmux/codec/ac4-dac4.md`) plus the sync
/// word, the 16-bit size field, the 24-bit extension and the `crc_word`.
/// AC-4 is the one framing here whose frames are not bounded by
/// [`AUDIO_CARRY_MAX_BYTES`].
pub(super) const AC4_CARRY_MAX_BYTES: usize = 0x00FF_FFFF + 2 + 2 + 3 + 2;

/// The most one audio PID's carry may hold for `kind`.
pub(super) fn audio_carry_limit(kind: &AudioKind) -> usize {
    match kind {
        AudioKind::Ac4 { .. } => AC4_CARRY_MAX_BYTES,
        _ => AUDIO_CARRY_MAX_BYTES,
    }
}

/// Counts one byte-offset probe of a codec-config sync scanner
/// ([`find_sync`]).
///
/// Test-only instrumentation for the r04-W47 complexity bound: the codec probes
/// must scan the *newest* access unit only, so the total probes a demux spends
/// on a never-resolving PID must stay proportional to the input length, not to
/// its square. The counter is read by
/// `probe_sync_scan_work_is_linear_in_the_input_not_quadratic`, which asserts
/// the bound, and is incremented where the scan really looks at a byte (the
/// frame walk reports every offset it examines) rather than re-derived by the
/// test, so the number it measures is the work the demux really did.
/// Per-thread because the crate's own test suite runs in parallel: a
/// process-wide counter would be summed across unrelated tests, so the bound
/// would measure other tests' demux work instead of this one's.
///
/// Compiled only for the test build — the crate is `no_std`, where
/// `thread_local!` is not available, and nothing outside a test reads it.
#[cfg(test)]
pub(crate) mod probe_counter {
    thread_local! {
        static SYNC_PROBES: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
        static PROMOTE_VISITS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    }

    pub(crate) fn record_promote_visit() {
        PROMOTE_VISITS.with(|c| c.set(c.get().wrapping_add(1)));
    }

    pub(crate) fn promote_visits() -> u64 {
        PROMOTE_VISITS.with(|c| c.get())
    }

    pub(crate) fn record() {
        SYNC_PROBES.with(|c| c.set(c.get().wrapping_add(1)));
    }

    pub(crate) fn read() -> u64 {
        SYNC_PROBES.with(|c| c.get())
    }
}
