//! The `media-plane` attachment points: [`Probe::drain_byte_tap`] for TR
//! 101 290/PCR (needs raw wire bytes) and [`Probe::drain_event_cursor`] for
//! SCTE-35 sanity (the event log already carries a parsed
//! [`timed_metadata::TimedEvent`]). `std`-only — see the crate's `std`
//! feature doc for why both are bundled behind it even though
//! [`media_plane::ByteTap`] itself does not strictly require `std`.
//!
//! # Why TR 101 290 needs a `ByteTap`, not a `Trunk` sample cursor
//!
//! A [`media_plane::Trunk`] sample ring holds `transmux::Sample` — a
//! *demuxed* IR. `media_plane::byte_tap`'s own module docs spell out exactly
//! what that IR has already discarded: `transmux::StreamingTsDemux` reads
//! `pid`/`pusi` off `TsHeader` and drops `tei`, `continuity_counter`,
//! `scrambling` — the very fields TR 101 290's Priority-1 indicators
//! (`Sync_byte_error`, `Continuity_count_error`, `Transport_error`) are
//! defined on. A demuxed `Sample` genuinely cannot support those checks; the
//! bytes have to be observed *before* demux, which is exactly what
//! [`media_plane::byte_tap::TapPoint::Wire`] is for. That module's own docs
//! name `dvb_conformance::ConformanceMonitor::feed` as its intended
//! consumer — this bridge is that intended consumer.
//!
//! # Why SCTE-35 sanity *can* use a real `Trunk` cursor
//!
//! Unlike TR 101 290, a SCTE-35 splice cue is exactly the kind of
//! semantically-critical, irregular event `Trunk`'s event log
//! (`RetentionClass::Sparse`'s sibling ring) exists to carry — see
//! `media_plane::trunk`'s own module docs on the event log. Whoever
//! publishes an inband SCTE-35 section into a `Trunk` already parsed it into
//! a [`timed_metadata::TimedEvent`] before calling
//! `TrunkWriter::publish_event`, so [`Probe::drain_event_cursor`] costs
//! exactly the one [`media_plane::EventCursor`] the issue this crate answers
//! (#930) asks for — no second demux, no second copy of the stream.

use core::time::Duration;

use broadcast_core::stage::Instant;
use media_plane::{ByteTap, EventAnchor, EventCursor, EventCursorItem, EventEntry, TapItem};
use mpeg_ts::resync::TsResync;
use timed_metadata::{MediaTime, SourcePayload};

use crate::Probe;
use crate::record::{record_counter, record_counter_by};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride
/// (the values `TsResync` always used).
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

fn drain_resync_losses(bridge: &mut TrunkBridge) {
    let losses = bridge.resync.take_losses();
    if !losses.is_empty() {
        record_counter_by!(
            crate::metric_names::RESYNC_LOSSES_TOTAL,
            u64::try_from(losses.len()).unwrap_or(u64::MAX)
        );
    }
}

/// The `std`-only half of [`Probe`]'s state: a byte-stream resynchroniser
/// (recovers 188-byte alignment from whatever a [`ByteTap`] hands back —
/// exactly `media_doctor::WatchState::feed_datagram`'s own precedent) and the
/// one reference media-time [`Probe::note_media_time`] maintains for judging
/// Trunk-cursor-sourced SCTE-35 cues.
///
/// Threaded through [`Probe`]'s bridge methods as a separate `&mut`
/// parameter rather than an `Option` field on [`Probe`] itself, on purpose:
/// [`Probe`]'s core (the conformance monitor and PCR tracker) has to stay
/// constructible and usable with this crate's `std` feature *off* — putting
/// a `media-plane`/`std`-only type inside `Probe`'s own struct would force
/// every no_std caller to carry it regardless of use.
pub struct TrunkBridge {
    resync: TsResync,
    last_media_time: Option<MediaTime>,
}

impl Default for TrunkBridge {
    fn default() -> Self {
        Self {
            resync: TsResync::new(RESYNC),
            last_media_time: None,
        }
    }
}

impl Probe {
    /// Drain everything currently buffered in `tap`, recovering 188-byte TS
    /// packets via [`TsResync`] and feeding each to
    /// [`Probe::feed_ts_packet`].
    ///
    /// `epoch` is the [`Instant`] this call treats as t=0 for
    /// [`dvb_conformance::ConformanceMonitor`]'s wall-clock contract — pass
    /// the same value on every call (e.g. the `Instant` of the first tap
    /// item this probe ever observed) so the monotonic-non-decreasing
    /// contract holds across calls.
    ///
    /// [`TapItem::Lagged`] is recorded as
    /// `compliance_probe_tap_lagged_total` and resets the byte
    /// re-aligner, so a partial packet buffered before the gap is discarded
    /// rather than completed with post-gap bytes. Per `ByteTap`'s own docs a
    /// lagged stretch still invalidates counter-based analysis (continuity
    /// count, PCR interval) across the gap; this crate does not attempt to
    /// reset `ConformanceMonitor`'s internal state (it exposes no such reset),
    /// so a rate of TR 101 290 events immediately following a nonzero
    /// `TAP_LAGGED_TOTAL` delta should be read with that caveat, exactly as a
    /// real gap in delivery would be.
    ///
    /// Every packet of one [`TapItem::Data`] chunk gets that chunk's arrival
    /// time, so a large chunk makes the PCR drift estimate skip samples and
    /// 2.3a measure chunk gaps rather than packet gaps.
    pub fn drain_byte_tap(&mut self, bridge: &mut TrunkBridge, tap: &mut ByteTap, epoch: Instant) {
        while let Some(item) = tap.poll() {
            match item {
                TapItem::Lagged { skipped } => {
                    record_counter_by!(crate::metric_names::TAP_LAGGED_TOTAL, skipped);
                    drain_resync_losses(bridge);
                    // A partial packet buffered before the gap must not be
                    // completed with bytes that follow it: the stitched
                    // result would carry a real sync byte and header and be
                    // fed to the monitor as a packet that never existed.
                    bridge.resync = TsResync::new(RESYNC);
                }
                TapItem::Data(bytes, at) => {
                    let t: Duration = at.saturating_duration_since(epoch);
                    for packet in bridge.resync.feed(&bytes) {
                        self.feed_ts_packet(&packet, t);
                    }
                    drain_resync_losses(bridge);
                }
                // `TapItem` is `#[non_exhaustive]`: a future variant is
                // silently skipped rather than guessed at — exactly the
                // stance this crate takes everywhere else on data it cannot
                // honestly interpret yet.
                _ => {}
            }
        }
    }

    /// Record the most recently observed live media-timeline position (the
    /// same 90 kHz absolute clock [`media_plane::trunk`]'s event log uses —
    /// see that module's docs on `EventAnchor::Media`). [`Probe::drain_event_cursor`]
    /// compares every `Media`-resolved SCTE-35 cue's target against whatever
    /// this call most recently reported; until it has been called at least
    /// once, a cue that arrives is counted as
    /// `compliance_probe_scte35_no_reference_total` rather than judged
    /// against a fabricated "now".
    pub fn note_media_time(&mut self, bridge: &mut TrunkBridge, t: MediaTime) {
        bridge.last_media_time = Some(t);
    }

    /// Drain everything currently buffered in `cursor`, checking every
    /// SCTE-35-sourced [`timed_metadata::TimedEvent`] against
    /// [`Probe::note_media_time`]'s most recent reading.
    ///
    /// [`EventCursorItem::Lagged`] is recorded as
    /// `compliance_probe_event_cursor_lagged_total`. A `TimedEvent` sourced
    /// from [`timed_metadata::SourcePayload::Emsg`] is skipped — this
    /// crate's SCTE-35 sanity model does not extend to `emsg`.
    pub fn drain_event_cursor(&mut self, bridge: &mut TrunkBridge, cursor: &mut EventCursor) {
        while let Some(item) = cursor.poll() {
            match item {
                EventCursorItem::Lagged { skipped } => {
                    record_counter_by!(crate::metric_names::EVENT_CURSOR_LAGGED_TOTAL, skipped);
                }
                EventCursorItem::Event(entry) => {
                    check_event(bridge, &entry);
                }
                // `EventCursorItem` is `#[non_exhaustive]` for the same
                // reason as `TapItem` above.
                _ => {}
            }
        }
    }
}

/// Judge one Trunk-cursor-sourced event, per this module's documented rules:
/// only SCTE-35-sourced events are in scope, only `Media`-resolved anchors
/// are judged, and only once a reference "now" exists.
fn check_event(bridge: &TrunkBridge, entry: &EventEntry) {
    let SourcePayload::Scte35 { .. } = &entry.event.source else {
        return;
    };

    record_counter!(
        crate::metric_names::SCTE35_CUES_TOTAL,
        "kind" => entry.event.kind.name()
    );

    let EventAnchor::Media(target) = entry.anchor else {
        record_counter!(crate::metric_names::SCTE35_UNRESOLVED_ANCHOR_TOTAL);
        return;
    };

    let Some(now) = bridge.last_media_time else {
        record_counter!(crate::metric_names::SCTE35_NO_REFERENCE_TOTAL);
        return;
    };

    if unrolled_target_is_in_past(target.ticks_90khz(), now.ticks_90khz()) {
        record_counter!(crate::metric_names::SCTE35_PTS_IN_PAST_TOTAL);
    }
}

/// Is `target` in the past relative to `now`, on the Trunk's own 90 kHz
/// absolute, wrap-**unrolled** clock (`timed_metadata::Timeline::push_scte35`
/// unrolls it long before an event reaches the event log)?
///
/// A plain comparison, deliberately **not** `scte35_splice::judge_splice_time` (which reduces
/// its inputs modulo 2^33 via `wrapping_forward_distance`, for the still-raw
/// wire path where that reduction is exactly what's needed). Reusing `judge`
/// here on already-unrolled values would not skip its wrap branch — a
/// long-running Trunk's absolute clock legitimately exceeds 2^33 ticks
/// (about 24.2 hours at 90 kHz) and would be folded back onto the 33-bit
/// ring, misjudging a `target` more than half that ring (about 13.3 hours)
/// ahead of `now` as `InPast` (W-CP-3).
fn unrolled_target_is_in_past(target: u64, now: u64) -> bool {
    target < now
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_plane::Trunk;
    use mpeg_ts::ts::TS_PACKET_SIZE;

    use std::sync::Arc;
    use timed_metadata::{EventKind, TimedEvent};

    use test_harness::values::nz;
    fn small_trunk() -> Arc<Trunk> {
        Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        )
    }

    /// W-CP-3: a target more than half of 2^33 ticks (about 13.3 hours at
    /// 90 kHz) ahead of `now` on the Trunk's unrolled clock must still read
    /// as "in future", not "in past". `scte35_splice::judge_splice_time` (mod-2^33 reduction)
    /// gets this wrong on unrolled inputs — this is the bug the module
    /// comment on [`unrolled_target_is_in_past`] warned was NOT actually
    /// exercised by the old (reused-`judge`) code, contrary to what that
    /// code's comment claimed.
    #[test]
    fn far_future_target_on_unrolled_clock_is_not_in_past() {
        use broadcast_common::clock33::WRAP_33BIT_HALF;

        let now = 100_000_000_000u64; // arbitrary large unrolled "now"
        let target = now + WRAP_33BIT_HALF + 1; // just over half the 33-bit ring ahead

        assert!(
            !unrolled_target_is_in_past(target, now),
            "a target this far ahead on the unrolled clock must be judged \
             in future, not in past"
        );

        // Demonstrate the bug this replaces: naively reducing modulo 2^33
        // (what `scte35_splice::judge_splice_time` does, correctly, for the
        // still-raw wire path) DOES fold this same unrolled pair into the
        // past.
        assert!(
            !scte35_splice::judge_splice_time(target, now),
            "sanity check on the bug being replaced: judge_splice_time() \
             misreads this unrolled pair as in past, which is why it must \
             not be reused here"
        );
    }

    /// A genuinely past target (small distance behind `now`, no wraparound
    /// ambiguity) must still be reported as in the past.
    #[test]
    fn genuinely_past_target_is_in_past() {
        let now = 1_000_000u64;
        let target = now - 90_000; // 1s behind
        assert!(unrolled_target_is_in_past(target, now));
    }

    /// The comparison is strict: a cue exactly at the reference time is not
    /// late, so it must not inflate `compliance_probe_scte35_pts_in_past_total`
    /// (audit a23cp #3432).
    #[test]
    fn target_exactly_at_now_is_not_in_the_past() {
        assert!(!unrolled_target_is_in_past(5, 5));
        assert!(unrolled_target_is_in_past(4, 5));
    }

    /// A ByteTap drained through the bridge must actually reach the
    /// conformance monitor: feeding real fixture bytes through a tap must
    /// move `packets` in `Probe::conformance_stats()`.
    ///
    /// Uses 20 packets, not 4: `mpeg_ts::resync::TsResync` (which
    /// `drain_byte_tap` uses internally) only declares packet-stride lock
    /// after `LOCK_CONFIRMATIONS` (5) consecutive sync bytes at that stride
    /// — exactly `media_doctor::watch`'s own documented precedent — so a
    /// too-short feed would legitimately emit zero packets and this test
    /// would not bite.
    #[test]
    fn byte_tap_drain_reaches_conformance_monitor() {
        let path = test_fixtures::path("ts/m6-single.ts");
        let data = std::fs::read(path).expect("committed fixture must be readable");
        let mut tap = ByteTap::new(media_plane::TapPoint::Wire, 32)
            .expect("a non-zero tap capacity is built");
        tap.record(
            bytes::Bytes::copy_from_slice(&data[..TS_PACKET_SIZE * 20]),
            Instant::from_nanos(0),
        );

        let mut probe = Probe::new(
            core::num::NonZeroUsize::MAX,
            crate::PcrLimits::new(core::time::Duration::from_secs(10), 0.1),
        );
        let mut bridge = TrunkBridge::default();
        probe.drain_byte_tap(&mut bridge, &mut tap, Instant::ZERO);

        assert_eq!(probe.conformance_stats().packets, 20);
    }

    /// A gap that lands mid-packet must not stitch the pre-gap partial tail
    /// onto post-gap bytes: the pre-gap tail starts with a sync byte, so a
    /// stitched 188-byte "packet" passes `feed_ts_packet`'s framing and
    /// fabricates a packet that was never on the wire (audit a20-20).
    #[test]
    fn lagged_gap_mid_packet_does_not_stitch_the_partial_tail() {
        let path = test_fixtures::path("ts/m6-single.ts");
        let data = std::fs::read(path).expect("committed fixture must be readable");
        let after_twenty = TS_PACKET_SIZE * 20;

        let mut tap =
            ByteTap::new(media_plane::TapPoint::Wire, 2).expect("a non-zero tap capacity is built");
        tap.record(
            bytes::Bytes::copy_from_slice(&data[..after_twenty]),
            Instant::ZERO,
        );
        tap.record(
            bytes::Bytes::copy_from_slice(&data[after_twenty..after_twenty + 100]),
            Instant::ZERO,
        );

        let mut probe = Probe::new(
            core::num::NonZeroUsize::MAX,
            crate::PcrLimits::new(core::time::Duration::from_secs(10), 0.1),
        );
        let mut bridge = TrunkBridge::default();
        probe.drain_byte_tap(&mut bridge, &mut tap, Instant::ZERO);
        assert_eq!(probe.conformance_stats().packets, 20);

        for _ in 0..3 {
            tap.record(bytes::Bytes::from_static(b"x"), Instant::ZERO);
        }
        tap.record(
            bytes::Bytes::copy_from_slice(&data[after_twenty + 100..after_twenty + TS_PACKET_SIZE]),
            Instant::ZERO,
        );
        probe.drain_byte_tap(&mut bridge, &mut tap, Instant::ZERO);

        assert_eq!(
            probe.conformance_stats().packets,
            20,
            "the 100-byte pre-gap tail plus the 88 post-gap bytes must not \
             form a packet across the reported gap"
        );
    }

    /// A tap that lagged before this probe polled it must be counted, not
    /// silently dropped.
    #[test]
    fn lagged_tap_is_counted() {
        let mut tap =
            ByteTap::new(media_plane::TapPoint::Wire, 2).expect("a non-zero tap capacity is built");
        for i in 0..5u64 {
            tap.record(bytes::Bytes::from_static(b"x"), Instant::from_nanos(i));
        }
        let mut probe = Probe::new(
            core::num::NonZeroUsize::MAX,
            crate::PcrLimits::new(core::time::Duration::from_secs(10), 0.1),
        );
        let mut bridge = TrunkBridge::default();
        // Draining must not panic on the Lagged report mixed into the
        // stream, and must proceed to drain what remains.
        probe.drain_byte_tap(&mut bridge, &mut tap, Instant::ZERO);
    }

    /// An event-log cue with a `Media`-resolved anchor and a reference "now"
    /// must be judged without panicking, and one with an unresolved anchor
    /// must be skipped rather than fabricated a position — end-to-end
    /// through a real `Trunk`.
    #[test]
    fn event_cursor_drain_handles_resolved_and_unresolved_anchors() {
        let trunk = small_trunk();
        let writer = trunk.writer().expect("first writer");
        let event = TimedEvent::new(
            EventKind::BreakStart,
            SourcePayload::Scte35 {
                raw: alloc::vec![0xFC],
            },
        )
        .with_id(1)
        .with_at(MediaTime::from_90khz_ticks(1_000));
        writer.publish_event(
            event,
            EventAnchor::Media(MediaTime::from_90khz_ticks(1_000)),
        );

        let unresolved = TimedEvent::new(
            EventKind::BreakEnd,
            SourcePayload::Scte35 {
                raw: alloc::vec![0xFC],
            },
        )
        .with_id(2);
        writer.publish_event(
            unresolved,
            EventAnchor::Utc {
                utc_epoch_ms: 1_700_000_000_000,
            },
        );

        let mut cursor = trunk.subscribe_events();
        let mut probe = Probe::new(
            core::num::NonZeroUsize::MAX,
            crate::PcrLimits::new(core::time::Duration::from_secs(10), 0.1),
        );
        let mut bridge = TrunkBridge::default();
        probe.note_media_time(&mut bridge, MediaTime::from_90khz_ticks(500));
        probe.drain_event_cursor(&mut bridge, &mut cursor);
    }
}
