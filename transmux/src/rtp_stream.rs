//! Streaming RTP depayloader — RFC 6184 (H.264) / RFC 3640 (AAC).
//!
//! The one RTP depayloader: fed RTP packets incrementally via [`RtpStreamDepacketiser::push`], it emits fully-timed
//! [`Sample`]s (real per-AU `duration` from RTP-timestamp deltas, `is_sync`
//! from IDR detection) carrying the real [`CodecConfig`] supplied at
//! construction (e.g. from [`crate::rtp_sdp`]).
//!
//! See `private/specs-verified/mpeg/transmux/rtp/rtp-payload-formats.md`
//! for the RFC background and timing-model specification.
//!
//! # Timing model
//!
//! - Per track, the IR timescale is the RTP `clock_rate` (video: 90 kHz;
//!   AAC: the sample rate).
//! - A sample's `duration` is the RTP-timestamp delta to the *next* access
//!   unit's timestamp — so a sample can only be emitted once the following
//!   AU's timestamp is known (one-AU emission latency). `flush`
//!   emits the final pending AU using the last-computed duration (there is
//!   no "next" AU to measure against).
//! - The 32-bit wire RTP timestamp is unwrapped to a monotonic `u64` **once,
//!   here at the demux edge** (RFC 3550 §5.1), and carried into each sample's
//!   **absolute** `dts`/`pts` (media plane step 2c) — nothing downstream
//!   re-derives it.
//! - `is_sync` comes straight from the reassembled access unit
//!   (IDR detection for video; always `true` for audio).
//! - **Video `dts`** is derived, not copied: RTP carries only a presentation
//!   timestamp on the wire (RFC 6184 §5.1's sampling time) and delivers access
//!   units in decoding order, so with B-frames the wire timestamps step
//!   backward. `dts` is the presentation-ordered timestamp grid shifted by the
//!   codec's reorder depth, giving `dts` strictly increasing and `dts <= pts`
//!   on every sample; a stream without reorder keeps `dts == pts`. The rule,
//!   its spec basis (ITU-T H.264 §E.2.1 `max_num_reorder_frames`) and its
//!   latency are specified in [`crate::dts_derive`]. The reorder itself is still
//!   reported — a wire timestamp earlier than a previous one raises
//!   [`RtpLossEvent::NonMonotonicTimestamp`] (audit r04-W29).
//! - Each track independently rebases its first unwrapped timestamp to
//!   `start_decode_time = 0` (via the caller assembling each track from its
//!   spec plus the emitted samples) **unless** an RTCP Sender Report
//!   has been fed for at least two tracks (issue #722): RTP timestamps alone
//!   carry no cross-stream relationship (RFC 3550 §5.1 — each SSRC's clock
//!   has an arbitrary random offset), so recovering true A/V sync needs the
//!   NTP-wallclock ↔ RTP-timestamp correlation each Sender Report carries
//!   (RFC 3550 §6.4.1). Feed reports via [`RtpStreamDepacketiser::push_sender_report`]
//!   / [`RtpStreamDepacketiser::push_rtcp`] as they arrive on a track's RTCP
//!   channel, then read [`RtpStreamDepacketiser::sync_start_decode_times`]
//!   once at least two tracks have an anchor: it maps every anchored
//!   track's first sample onto one common wallclock and returns each
//!   track's `start_decode_time` (in that track's own `clock_rate` ticks)
//!   relative to the earliest of them — preserving the real inter-track
//!   offset instead of discarding it. This is strictly additive: with no
//!   Sender Reports fed (or fewer than two anchored tracks), the method
//!   returns an empty `Vec` and callers keep the v1
//!   independent-rebase-to-0 behaviour unchanged.
//! - When an RFC 3640 `AAC-hbr` packet aggregates more than one access unit,
//!   all AUs in that packet share the RTP timestamp (§3.2.3.1: the timestamp
//!   is the first AU's, the rest follow back to back). Once the next packet's
//!   timestamp is known, the group's step is divided evenly across its AUs, so
//!   each gets its own `pts` and a non-zero `duration`. Several packets of one
//!   timestamp are one group. A group is held up to
//!   [`RtpStreamLimits::max_reorder_window`] AUs and
//!   [`RtpStreamLimits::max_au_bytes`]; past either, what is held is emitted
//!   spaced by the known AU duration and the group goes on from there, or, with
//!   no duration known, is reported as [`RtpLossEvent::DroppedAccessUnit`].
//!
//! # Loss and reorder detection (issue #779)
//!
//! RTP runs over UDP: loss, reordering, and duplication are all normal, not
//! exceptional. Before this, [`push`](RtpStreamDepacketiser::push) decided access-unit
//! boundaries purely from the RTP timestamp and the marker bit, and never
//! looked at the sequence number at all — a dropped FU-A fragment was
//! concatenated with its neighbours into a malformed access unit and handed
//! downstream with no diagnostic trail.
//!
//! Each track now keeps RFC 3550 §5.1 sequence-number state, compared with
//! **wrapping** arithmetic (never `>` — the field is 16 bits and wraps every
//! 65536 packets, exactly like this module's own `unwrap_ts` for the
//! 32-bit timestamp). RFC 3550 §A.1's `update_seq` is the standard's
//! validity-check algorithm; the discipline it embodies (wrapping
//! comparison, SSRC-scoped state, treating a new SSRC as a new source) is
//! transcribed and cited in full at
//! `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md`, along with a precise
//! account of where this implementation follows it and where it must
//! diverge (that RFC's algorithm classifies validity for RTCP statistics; it
//! never reorders, because nothing in plain RTCP loss accounting needs
//! packets delivered in order — H.264 FU-A reassembly does).
//!
//! - **Source validation (§A.1 `probation`)**: the first packet of a session
//!   takes the new-source branch and does *not* run `update_seq`, so the
//!   `MIN_SEQUENTIAL` = 2 sequential packets §A.1 requires complete on the
//!   **third** packet seen. No media is delayed for probation (see
//!   `SeqState::admit`), so this only means the source is declared valid one
//!   packet later than §A.1's own count would suggest.
//! - **In order**: reassembled immediately, as before.
//! - **Reordered within a small window**: held in a bounded buffer
//!   (`RtpStreamTrack::with_reorder_depth`, default [`RtpStreamLimits::reorder_depth`])
//!   keyed by wire sequence number, and replayed in the correct order once
//!   the gap fills — reassembly then sees exactly the in-order byte stream.
//!   The buffer is a **hard bound**: this project has already shipped four
//!   unbounded-allocation vectors from RTP/TS input (`RtpStreamLimits::max_au_bytes`
//!   above is one of the fixes), so the reorder buffer never grows past its
//!   configured depth (momentarily `depth + 1` while a just-arrived packet
//!   is considered for the "closest to the hole" resume choice, then
//!   immediately collapsed back down — see `SeqState::force_resolve`).
//! - **Gap** (the buffer's window is exhausted, or end of stream forces a
//!   decision — [`RtpStreamDepacketiser::flush`]): [`RtpLossEvent::SequenceGap`]
//!   is recorded, the access unit under construction is dropped, and so is the
//!   next one unless its slices are all there (see "Which access units a gap
//!   costs").
//! - **Duplicate or misordered** (behind what the buffer waits for, or already
//!   sitting in it): discarded silently, exactly as RFC 3550 §A.1's
//!   fall-through "duplicate or reordered packet" arm treats it. Two costs are
//!   inherent to that rule and worth stating:
//!   - a jump **at most `MAX_MISORDER` (100) behind** `max_seq` is *accepted* by
//!     §A.1 as misordered, and only then found to be behind `expected` and
//!     dropped by the reorder buffer — so a backward move of up to 100 sequence
//!     numbers is lost media with no [`RtpLossEvent`]. §A.1 treats it that way
//!     because for loss statistics a small backward step is indistinguishable
//!     from a reorder, and a real seek or restart moves much further;
//!   - the first packet of a post-seek run is the one that *arms* `bad_seq`, so
//!     it is discarded (§A.1 returns 0 for it). A run whose first packet was an
//!     FU-A start therefore loses that fragment, which damages the access unit
//!     it belonged to ([`RtpLossEvent::DroppedAccessUnit`]); the run itself
//!     continues from its second packet.
//! - **Wild jump needing confirmation** (§A.1: ahead of `max_seq` by
//!   `MAX_DROPOUT` or more, or behind by more than `MAX_MISORDER`): the packet
//!   is **discarded** and `bad_seq = (seq + 1) & (RTP_SEQ_MOD - 1)` is
//!   remembered. Only if the *next* packet carries `bad_seq` — §A.1's "two
//!   sequential packets ... the other side restarted without telling us" — is
//!   the source re-synced. One stray far-behind packet therefore cannot move
//!   the stream's baseline at all (the pre-fix bug), and a real seek or
//!   restart, which always brings a *run* of packets at the new numbering,
//!   is adopted on its second packet.
//! - **Resync** (the confirmed restart above, e.g. an RTSP seek or a source
//!   restart that kept its SSRC): the baseline moves onto the new numbering,
//!   the in-progress access unit is dropped (it straddles the seam) and the
//!   reorder buffer is cleared, and the track's timestamp origin is
//!   re-established — the new run's timeline does not inherit a delta measured
//!   across the discontinuity, because each source instance's RTP clock origin
//!   is random (§5.1). No [`RtpLossEvent::SequenceGap`]: the sender renumbered,
//!   nothing was lost. Because §A.1's `init_seq` is all that carries over, the *next* run
//!   is an ordinary source from then on — nothing about the seam bounds it,
//!   so a run of any length (including one that wraps past the old numbering)
//!   is delivered in full, and a second seek resyncs the same way.
//!
//! ## Which access units a gap costs
//!
//! An access unit is emitted when its slices are known to be all there. The
//! decision is [`rtp_packet::payload::boundary`]'s, the same one the whole-buffer
//! `reassemble` functions of `rtp-packet` make, from the number of packets lost,
//! the timestamps and markers around the hole, and what the unit says of itself
//! (an access unit delimiter, a fragment's start bit, the first slice's
//! `first_mb_in_slice` or `first_slice_segment_in_pic_flag`):
//!
//! - the unit that was open when the packets went missing is dropped;
//! - the next unit is dropped when its first slice is not the picture's first,
//!   or cannot be read, or when it begins inside a fragmented NAL unit;
//! - otherwise it is emitted. Unless it is known to have lost nothing (one
//!   packet was lost out of an open unit in a stream seen to mark its unit ends;
//!   the last lost packet arrived unusable but with its marker readable and set;
//!   the unit opens with an access unit delimiter and is not a lone field, see
//!   below), it may lack what goes before
//!   the slices, that is a delimiter, SEI or parameter sets, and is reported as
//!   [`RtpLossEvent::UnprovenAccessUnitStart`];
//! - an AAC packet stands alone when it holds whole AUs. After a gap, a fragment
//!   is dropped, because nothing says which fragment it is;
//! - at [`RtpStreamDepacketiser::flush`] (and when another source takes over) a unit
//!   without a marker is dropped if the stream marks its unit ends;
//! - before a source's first packet nothing shows a loss. Its first unit is
//!   dropped when it opens with a slice and lacks the picture's first; otherwise it
//!   is emitted, and reported if a late packet of the same unit from before it
//!   arrives.
//!
//! The two fields of an H.264 frame may share one access unit, and then the
//! second alone looks like a picture, with a delimiter and a first slice of its
//! own. After a gap a unit that holds one field (`field_pic_flag`, read with the
//! parameter sets in force) is therefore dropped, unless the source has been seen
//! to send fields as units of their own and never two in one. While it has shown
//! neither, that unit and those behind it are held, at most sixteen, until a unit
//! known whole does; if none comes it is dropped. The held units count against
//! [`RtpStreamLimits::max_au_bytes`] together: when they reach it, the oldest is
//! resolved as undecided, dropped and reported. A live consumer therefore sees a
//! pause of up to sixteen units, or that many bytes, and then a burst, only for
//! field-coded H.264 after a gap.
//!
//! A packet of another SSRC is a stray, a second sender or a restart, and nothing
//! in it says which. [`rtp_packet::source`] decides (RFC 3550 §8.2, §A.1), with
//! the caller's [`RtpStreamLimits::source`]: every other source is held on
//! probation, and the followed one keeps its state, its open unit and its marker
//! and field knowledge meanwhile. The first packet of a track is followed at once.
//!
//! - A restart is followed one packet late with the presets, and what was held of
//!   the new source is then delivered; lost, reordered and repeated packets of it
//!   do not start the probation over.
//! - When the followed source is silent the track never waits longer than
//!   [`rtp_packet::SourceLimits::silence`] packets of others, whoever sent them.
//! - Of two full streams on one port one is followed while it sends; the other's
//!   packets are discarded.
//! - Every packet discarded unfollowed is counted in a
//!   [`RtpLossEvent::SourcePacketsDiscarded`]. The first unit of a source that
//!   lost packets that way has an unproven start, as after a gap.
//! - What the reorder buffer still held of the old source is delivered before the
//!   new one's first packet, with the gap it waited for.
//! - At [`RtpStreamDepacketiser::flush`] the packets held of a source heard only
//!   since the followed one's last packet are delivered, proven or not: a restart
//!   just before the end would be lost otherwise. The price is that a stray that is
//!   the last thing heard comes out too. A source heard while the followed one was
//!   still sending is a second sender: what is held of it is discarded.
//! - [`RtpStreamDepacketiser::push_rtcp`] applies an RTCP Goodbye: it lets the next
//!   packet of another source in without probation, and costs the source that said
//!   it nothing: what it still sends is delivered.
//!
//! An IDR (H.265: IRAP) picture emitted with an unproven start is a sync sample
//! only if a consumer can start there: every parameter set its slices refer to,
//! by id, came with it or is both in force and the one in the track's
//! configuration. The configuration's sets are what a muxer writes beside the
//! samples or puts in front of a sync sample that brings none, so a sync sample
//! that relies on a set replaced in band since would start with the wrong one.
//!
//! One known to be whole that brings no sets, and follows a dropped unit that may
//! have held them, needs only sets that are in force.
//!
//! What remains possible: a parameter set that changed in the gap. Nothing on the
//! wire shows it; the picture then refers, by the same id, to the old set, is
//! emitted and marked as if that were right, and decodes wrongly until the next
//! set arrives.
//!
//! Every received access unit that is not emitted is named by
//! [`RtpLossEvent::DroppedAccessUnit`] (one that outgrew
//! [`RtpStreamLimits::max_au_bytes`] is the error [`push`](RtpStreamDepacketiser::push)
//! returns); units of which nothing arrived are
//! inside the sequence numbers of a [`RtpLossEvent::SequenceGap`]. Packets lost
//! after the last one received leave no trace.
//!
//! ## Where the signal surfaces (design decision)
//!
//! Issue #778 (the MPEG-TS sibling of this issue — continuity-counter gaps
//! and `transport_error_indicator`) concluded that TR 101 290-style loss
//! belongs in the media plane's byte-level tap, *not* in the demux family's
//! own [`crate::ir::DemuxEvent`] vocabulary, because detecting a CC gap is a
//! pure re-scan of raw bytes: `media-doctor`, `dvb-conformance`, and
//! `ts-fix` each already implement it independently, entirely outside any
//! demuxer, over the same bytes a demuxer merely happens to also be
//! parsing. Widening `DemuxEvent` there would have duplicated a detector
//! that already exists three times over, in the wrong layer.
//!
//! None of that applies here, and the signal surfaces locally instead — a
//! new [`RtpLossEvent`], polled via [`RtpStreamDepacketiser::poll_loss_event`], scoped to
//! this module rather than folded into `DemuxEvent` (whose own doc comment
//! already draws its boundary at "the demux family's own vocabulary" —
//! `StreamingTsDemux` + `StreamingFlvDemux` — and this depacketiser is a
//! different spoke of the hub, not a member of that family):
//!
//! 1. **No detector to bridge.** Unlike #778, there is no existing RTP loss
//!    monitor anywhere in this workspace to wire in; it has to be written
//!    somewhere, and there is no "elsewhere" that already does this.
//! 2. **The signal and the corrective action share one piece of state.**
//!    A CC gap is diagnostic-only-by-construction: a tap can compute
//!    "sequence N is missing" from the wire bytes alone, without needing to
//!    know anything about framing, because nothing about *acting* on that
//!    gap requires framing state (TS payloads are independently
//!    re-synchronisable). An RTP sequence gap is different: knowing a
//!    packet is missing is only useful once paired with knowing *which*
//!    in-progress NAL it was fragmenting — and that is `TrackState`'s own
//!    `cur_pkts`/`cur_ts`, private reassembly state a separate tap could not
//!    see without independently re-implementing this entire module's FU-A
//!    tracking. The gap decision and the "drop this access unit" decision
//!    are the same decision, made from the same state, at the same moment —
//!    so they belong in the same place.
//!
//! A future consumer wanting this folded into a wider cross-container
//! vocabulary (mirroring `DemuxEvent`) remains free to do so additively —
//! [`RtpLossEvent`] is `#[non_exhaustive]` for exactly that reason — but
//! that is a decision for whoever builds that cross-container layer, not one
//! this module should presume.

use crate::dts_derive::{DecodeStepDurations, DepthExceeded, DtsDeriver, MAX_REORDER_DEPTH};
use crate::error::{Error, Result};
use crate::nal_params::TrackParameterSets;
use crate::pipeline::{CodecConfig, Sample, TrackSpec};
use crate::rtp::{
    RTP_SEQUENCE_SPACE, RTP_TIMESTAMP_SPACE, ReassembledAu, RtpHeader, RtpMediaKind,
    parse_rtp_header, reassemble_audio, reassemble_video, reassemble_video_h265,
};
use crate::rtp_fields::{FieldPairing, UnitPictures};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use broadcast_bitstream::slice_header::{AvcParamSets, AvcPicture};
use broadcast_core::Parse;
use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::Timescale;
use core::num::NonZeroUsize;
use rtp_packet::payload::boundary::{UnitBoundaries, UnitHead};
use rtp_packet::payload::{NAL_UNIT_OVERHEAD, aac, h264, h265};
use rtp_packet::rtcp::SenderReport;
use rtp_packet::{
    Discarded, ReorderBuffer, SeqValidity, SeqVerdict, SourceLimits, SourceSelector, Takeover,
    Verdict,
};

/// Number of fractional-second units in the 32.32 fixed-point NTP timestamp
/// format an RTCP Sender Report's `ntp_msw`/`ntp_lsw` carry (RFC 3550 §6.4.1,
/// citing RFC 5905 §6 for the NTP timestamp format itself): `2^32`.
const NTP_FRACTION_SCALE: f64 = 4_294_967_296.0;

/// The bounds the in-crate tests run with: the values the depacketiser used
/// before they became the caller's.
#[cfg(test)]
pub(crate) fn test_rtp_limits() -> RtpStreamLimits {
    RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_au_bytes(4 << 20)
        .with_max_reorder_window(256)
        .with_reorder_depth(16)
        .with_max_loss_events(NonZeroUsize::MAX)
        .with_max_track_wall_skew(core::time::Duration::from_secs(3600))
}

/// The caller's memory bounds for [`RtpStreamDepacketiser`]. RTP is
/// untrusted remote input; there is no default: the caller states each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpStreamLimits {
    /// Bytes one track's in-progress access unit (the raw RTP packets since
    /// the last completed AU, which feed the FU-A reassembly, and
    /// [`NAL_UNIT_OVERHEAD`] more for each NAL unit they will become) may reach. A
    /// dropped final FU-A fragment or a marker bit that never arrives would
    /// otherwise grow it for the life of the session. On overflow the AU is
    /// dropped, [`RtpStreamDepacketiser::push`] returns the recoverable
    /// [`Error::BufferCapExceeded`], and the next packet starts a fresh AU.
    /// Complete AUs waiting for their time or duration may hold as much again.
    pub max_au_bytes: usize,
    /// Access units one track may hold while their presentation order or
    /// durations are resolved: reordered video, or audio of one RTP timestamp.
    /// Past it the oldest are released. The units held also count against
    /// [`Self::max_au_bytes`] together, and are released early at it.
    pub max_reorder_window: usize,
    /// Packets the per-track sequence reorder buffer holds (see the module
    /// docs' "Loss and reorder detection") unless a track sets its own with
    /// [`RtpStreamTrack::with_reorder_depth`]. `0` treats any out-of-order
    /// arrival as a gap.
    pub reorder_depth: usize,
    /// Pending loss/reorder signals the depacketiser holds. Past it the oldest
    /// is dropped and counted in [`RtpStreamDepacketiser::dropped_loss_events`],
    /// so a caller that never calls [`RtpStreamDepacketiser::poll_loss_event`]
    /// holds a bounded queue.
    pub max_loss_events: NonZeroUsize,
    /// Largest wallclock distance between two tracks' first samples read as
    /// one sender's own offset. Tracks of one session share a sender, so a
    /// larger spread means an unsynchronised or wrong Sender Report NTP
    /// clock; [`RtpStreamDepacketiser::try_sync_start_decode_times`] then
    /// refuses to align them with [`WallSkewExceeded`].
    pub max_track_wall_skew: core::time::Duration,
    /// When a source of another SSRC takes over, and how much is held of such
    /// sources until then, for each track ([`rtp_packet::source`]).
    pub source: SourceLimits,
}

/// Second octet of the fixed RTP header (RFC 3550 §5.1): its high bit is the
/// marker.
const RTP_MARKER_BYTE: usize = 1;

/// Octets of the sequence number in the fixed RTP header (RFC 3550 §5.1).
const RTP_SEQUENCE_BYTES: core::ops::Range<usize> = 2..4;

/// The marker bit (RFC 3550 §5.1): the last packet of an access unit sets it.
const RTP_MARKER_BIT: u8 = 0x80;

/// Loss/reorder signal from [`RtpStreamDepacketiser`] (RFC 3550 §5.1
/// sequence-number semantics; see the module docs' "Loss and reorder
/// detection" section and `private/specs-verified/mpeg/transmux/rtp/rtp-sequence-validation.md` for
/// the RFC 3550 §A.1 discipline this is adapted from, and why the signal
/// surfaces here rather than in [`crate::ir::DemuxEvent`]).
///
/// `#[non_exhaustive]`: a future variant (e.g. a distinct signal for a
/// changed SSRC) is additive.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtpLossEvent {
    /// The sequence numbers strictly between `expected` and `got` were never
    /// recovered — either genuinely lost in transit, or reordered further
    /// than the bounded reorder window
    /// ([`RtpStreamTrack::with_reorder_depth`]) tolerates; from this
    /// depacketiser's point of view those are indistinguishable, and both
    /// require the same corrective action. Each access unit received in part
    /// that it cost follows as a [`Self::DroppedAccessUnit`].
    SequenceGap {
        /// The track this gap was observed on.
        track_id: TrackId,
        /// The SSRC (RFC 3550 §5.1) the gap was observed on.
        ssrc: u32,
        /// The sequence number that was expected next.
        expected: u16,
        /// The sequence number actually adopted as the new baseline.
        got: u16,
    },
    /// An access unit could not be reassembled and was dropped: after a
    /// [`Self::SequenceGap`] resync (e.g. the packet resumed on was itself an
    /// FU-A continuation fragment with no preceding start fragment in this
    /// run — RFC 6184 §5.8), or because it carried a packet type the
    /// depacketiser does not decode (STAP-B, MTAP, FU-B, RFC 6184 Table 1).
    /// The first is preceded, in the same [`RtpStreamDepacketiser::push`]
    /// call, by the `SequenceGap` that triggered the resync. The unit is named
    /// by the [`Self::DroppedAccessUnit`] that follows; an H.265 aggregation
    /// packet that kept some of its NAL units has none, because the unit is
    /// emitted.
    DamagedAccessUnit {
        /// The track this occurred on.
        track_id: TrackId,
    },
    /// An access unit's RTP timestamp was **earlier** than the previous
    /// access unit's, i.e. the stream's presentation order is not wire order
    /// (a B-frame reorder).
    ///
    /// RTP carries exactly one timestamp per access unit and it is the
    /// *sampling/presentation* time (RFC 6184 §5.1 for H.264, RFC 3640 §3.3.1
    /// for AAC), so the wire alone cannot supply an independent decode time.
    /// The video `dts` is derived from the reorder depth ([`crate::dts_derive`]),
    /// so a reordered source still yields a monotonic `dts`; this event reports
    /// that the wire order is not presentation order. Reported once per
    /// occurrence so a caller can count or route it.
    NonMonotonicTimestamp {
        /// The track this occurred on.
        track_id: TrackId,
        /// The previous access unit's unwrapped presentation timestamp, in the
        /// track's clock (the same unit as `Sample::timing` (`.pts`)).
        previous_pts: i64,
        /// This access unit's, which is earlier.
        pts: i64,
    },
    /// An access unit's presentation time was earlier than a decode timestamp
    /// already issued, so the assumed reorder depth was too small (a declared
    /// `max_num_reorder_frames` the stream violates, or reordering deeper than
    /// the start-of-stream probe saw). The sample keeps a strictly increasing
    /// `dts`, which therefore exceeds its `pts`; the depth grows so later
    /// samples recover. See [`crate::dts_derive`].
    ReorderDepthExceeded {
        /// The track this occurred on.
        track_id: TrackId,
        /// The reorder depth now in force, in frames.
        depth: usize,
        /// The offending sample's presentation timestamp, in the track's clock.
        pts: i64,
        /// The `dts` it was given.
        dts: i64,
    },
    /// An access unit received in whole or in part was discarded without being
    /// emitted: a loss damaged it or may have taken its start (module docs,
    /// "Which access units a gap costs"), it could not be reassembled, the
    /// reorder window overflowed its bound on AUs whose duration could not be resolved, or a sequence
    /// resync found held AUs for which no duration is known. One event per
    /// discarded AU, oldest first.
    DroppedAccessUnit {
        /// The track this occurred on.
        track_id: TrackId,
        /// The discarded AU's unwrapped presentation timestamp, in the track's
        /// clock (the same unit as `Sample::timing` (`.pts`)).
        pts: i64,
    },
    /// An access unit was emitted although something of it may be lost: packets
    /// before its first one are missing, nothing says whether they were its own,
    /// and its slices are all there (module docs, "Which access units a gap
    /// costs"). At most its access unit delimiter, SEI and parameter sets are
    /// missing.
    UnprovenAccessUnitStart {
        /// The track this occurred on.
        track_id: TrackId,
        /// The access unit's unwrapped presentation timestamp, in the track's
        /// clock (the same unit as `Sample::timing` (`.pts`)).
        pts: i64,
    },
    /// Packets of a source the track did not follow were discarded: a stray, or
    /// a second sender on the same port ([`rtp_packet::source`]). They never
    /// were part of the track's output. Successive discards of one source with
    /// no other event between them are one event.
    SourcePacketsDiscarded {
        /// The track they arrived on.
        track_id: TrackId,
        /// The source that sent them.
        ssrc: u32,
        /// How many.
        packets: u32,
    },
}

// `RtpLossEvent` is a data-carrying ADT (each variant is a distinct
// structured signal, not a flat spec code) — see this crate's
// `workspace-guards/tests/guards/label.rs` SKIP list (same category as `DemuxEvent`), so it
// is intentionally exempt from the #204 `name()`/`impl_spec_display!`
// convention.

/// One track's decode config for [`RtpStreamDepacketiser`].
#[non_exhaustive]
pub struct RtpStreamTrack {
    /// Track ID (matches the IR `track_id` this depayloader emits).
    pub track_id: TrackId,
    /// The payload format carried on this track's RTP stream.
    pub kind: RtpMediaKind,
    /// Real codec config (e.g. from [`crate::rtp_sdp`]).
    pub config: CodecConfig,
    /// RTP clock rate (Hz) — also used as the IR track timescale.
    pub clock_rate: Timescale,
    /// This track's reorder-buffer depth (packets), or `None` for
    /// [`RtpStreamLimits::reorder_depth`].
    reorder_depth: Option<usize>,
}

impl RtpStreamTrack {
    /// Build a track config from its fields, with the depacketiser's
    /// reorder-buffer depth ([`RtpStreamLimits::reorder_depth`]).
    pub fn new(
        track_id: TrackId,
        kind: RtpMediaKind,
        config: CodecConfig,
        clock_rate: Timescale,
    ) -> Self {
        Self {
            track_id,
            kind,
            config,
            clock_rate,
            reorder_depth: None,
        }
    }

    /// Override the bounded reorder-buffer depth (packets) for this track —
    /// see [`RtpStreamLimits::reorder_depth`] and the module docs' "Loss and reorder
    /// detection" section. `0` disables reordering entirely (any
    /// out-of-order arrival is immediately treated as a gap).
    pub const fn with_reorder_depth(mut self, reorder_depth: usize) -> Self {
        self.reorder_depth = Some(reorder_depth);
        self
    }
}

/// Per-(track, SSRC) RTP sequence-number tracking state.
///
/// Two layers, because RFC 3550 §A.1 and an H.264 FU-A reassembler want
/// different things from the same field:
///
/// 1. **[`SeqValidity`]** — a faithful transcription of §A.1's `update_seq`,
///    including `init_seq`, `probation`/`MIN_SEQUENTIAL`, `MAX_DROPOUT`,
///    `MAX_MISORDER`, `bad_seq` and `cycles`. It classifies each arriving
///    sequence number as in-order-with-tolerable-gap, duplicate/misordered, a
///    wild jump needing confirmation, or a confirmed restart, using only the
///    wrapping arithmetic §A.1 prescribes.
/// 2. **The reorder buffer** (`held`/`expected`) — §A.1 never reorders,
///    because RTCP loss accounting does not need packets *delivered* in order.
///    FU-A reassembly does (RFC 6184 §5.8: fragment order *is* the data), so
///    an accepted packet ahead of the hole is held briefly and replayed in
///    order once the hole fills or the bound is reached (a declared gap).
struct SeqState {
    /// Which SSRC is followed, and which others are on probation (RFC 3550
    /// §8.2, §A.1). A source that takes over (a stream restart) resets
    /// tracking rather than raising a gap; a stray packet changes nothing.
    source: SourceSelector<Vec<u8>>,
    /// The reorder buffer: packets received ahead of the sequence number it
    /// waits for, held (raw wire bytes) so they can be replayed in order once
    /// the hole fills. Bounded: never holds more than `reorder_depth` entries
    /// at rest (see [`Self::admit_followed`] / [`Self::force_resolve`]).
    buffer: ReorderBuffer<Vec<u8>>,
    /// RFC 3550 §A.1's per-source validity state.
    validity: SeqValidity,
    /// The source these numbers are of.
    ssrc: u32,
    /// The sequence number of the source's first packet.
    origin: u16,
    /// Whether the source's first packet is still to come.
    fresh: bool,
    /// Timestamp and marker of the packet that armed §A.1's `bad_seq`: when the
    /// next one confirms the restart, this is the packet lost just before it.
    armed: Option<(u32, bool)>,
}

/// One [`SeqState::admit_followed`] call's outcome.
#[derive(Default)]
struct Admission {
    /// `Some((expected, got))` if a gap was declared as a result — the
    /// caller must drop any access unit under construction.
    gap: Option<(u16, u16)>,
    /// Whether the sequence numbering itself moved (a source restart, RFC 3550
    /// §A.1). There is no missing media to report, but any access unit under
    /// construction is still known-broken across the seam and must be
    /// dropped, and the depacketiser's timeline assumptions must be
    /// re-established.
    resynced: bool,
    /// Whether this is a late packet from before the source's first one.
    predates_source: bool,
    /// Packets released for reassembly this call, in sequence order (may be
    /// empty — held for reorder, or a discarded duplicate).
    released: Vec<Vec<u8>>,
}

impl SeqState {
    fn new(source: SourceLimits) -> Self {
        Self {
            source: SourceSelector::new(source),
            buffer: ReorderBuffer::new(),
            validity: SeqValidity::default(),
            ssrc: 0,
            origin: 0,
            fresh: false,
            armed: None,
        }
    }

    /// Start following the source whose first packet has number `seq`: there is
    /// nothing to have lost yet (RFC 3550 §8.2).
    fn begin_source(&mut self, ssrc: u32, seq: u16) {
        self.ssrc = ssrc;
        self.origin = seq;
        self.fresh = true;
        self.armed = None;
        self.buffer.restart(seq);
        self.validity.new_source(seq);
    }

    /// A packet of the source being followed.
    ///
    /// 1. §A.1's `update_seq` classifies the number. A rejected number
    ///    (`WildJumpArmed`) is discarded outright; the *next* wild number may
    ///    re-sync (`Valid { restarted: true }`), which also resets the reorder
    ///    buffer: the numbering space itself moved.
    /// 2. A number behind what the buffer waits for is a duplicate or a very
    ///    late reorder, discarded silently (§A.1's fall-through arm).
    /// 3. Otherwise the packet is released, or held if it is ahead of a hole
    ///    that the bounded reorder buffer can still wait out.
    fn admit_followed(
        &mut self,
        reorder_depth: usize,
        header: &RtpHeader<'_>,
        packet: &[u8],
    ) -> Admission {
        let seq = header.sequence;
        if core::mem::take(&mut self.fresh) {
            self.buffer.advance();
            return Admission {
                released: alloc::vec![packet.to_vec()],
                ..Admission::default()
            };
        }
        match self.validity.update_seq(seq) {
            SeqVerdict::Probation => {
                // The source's own probation (RFC 3550 §A.1) only keeps
                // `max_seq` from reading a stray number as a restart. Which
                // source to believe was decided before, by `source`.
            }
            SeqVerdict::WildJumpArmed => {
                // §A.1 returned 0 having armed `bad_seq`: the packet is
                // discarded, and the reorder buffer is not touched, so a stray
                // far-behind number cannot drag the live run backwards (the
                // pre-fix bug: one late packet 101 behind resynced
                // immediately).
                self.armed = Some((header.timestamp, header.marker));
                return Admission::default();
            }
            SeqVerdict::Valid { restarted: true } => {
                // §A.1's "two sequential packets ... just re-sync". The
                // new run starts here: adopt it and drop everything the
                // old one left, including a hole the buffer was waiting
                // on. Nothing about the seam persists (only `init_seq`'s
                // state carries over), so the new run is an ordinary
                // source from here on however far it climbs — a run that
                // passes the old numbering, or the 16-bit wrap, is
                // delivered in full, and a later seek resyncs the same
                // way.
                self.buffer.restart(seq.wrapping_add(1));
                self.origin = seq;
                return Admission {
                    resynced: true,
                    released: alloc::vec![packet.to_vec()],
                    ..Admission::default()
                };
            }
            _ => {}
        }

        let distance = self.buffer.distance(seq);
        if distance == 0 {
            self.buffer.advance();
            let mut released = alloc::vec![packet.to_vec()];
            self.drain_contiguous(&mut released);
            return Admission {
                released,
                ..Admission::default()
            };
        }
        if distance < 0 {
            // Behind what the reorder buffer is waiting for: a duplicate of a
            // packet already delivered, or a very late arrival for one already
            // declared lost. RFC 3550 §A.1's fall-through "duplicate or
            // reordered packet" arm takes no corrective action.
            return Admission {
                predates_source: RTP_SEQUENCE_SPACE.signed(u64::from(self.origin), u64::from(seq))
                    < 0,
                ..Admission::default()
            };
        }
        if self.buffer.holds(distance) {
            // Duplicate of an already-held future packet.
            return Admission::default();
        }
        self.buffer.hold(distance, packet.to_vec());
        if self.buffer.held_len() <= reorder_depth {
            // Still within the bounded window: wait.
            return Admission::default();
        }
        // The buffer's bound is reached (momentarily `reorder_depth + 1`,
        // collapsed back down by `force_resolve` below, never sustained):
        // the hole cannot be waited out any longer. Force a decision.
        let (expected, got, released) = self
            .force_resolve()
            .expect("held is non-empty: just pushed to it");
        Admission {
            gap: Some((expected, got)),
            released,
            ..Admission::default()
        }
    }

    /// Force a decision when the buffer can wait no longer (its bound was
    /// reached mid-stream, or end of stream — [`RtpStreamDepacketiser::flush`]
    /// — forces one): pick the held packet with the smallest wrapping
    /// distance from `expected` (RFC 3550 §A.1's wrapping-distance
    /// discipline, applied to choosing a resume point rather than
    /// classifying validity), declare the sequence numbers strictly between
    /// `expected` and it lost, adopt it as the new baseline, and drain
    /// whatever else in `held` is now consecutively reachable from there —
    /// so a run of packets that arrived correctly *after* the one genuinely
    /// lost packet is never discarded along with it. Returns `None` if
    /// `held` is empty (nothing to resolve).
    fn force_resolve(&mut self) -> Option<(u16, u16, Vec<Vec<u8>>)> {
        let (first, _) = self.buffer.first_held()?;
        let skipped = self.buffer.skip_to(first);
        let mut released = Vec::new();
        self.drain_contiguous(&mut released);
        Some((skipped.from_seq, skipped.to_seq, released))
    }

    /// Drain any packets in the reorder buffer that are now consecutively
    /// next after the one it waits for, appending each to `out` — the
    /// mechanism that reassembles a reordered run into the original wire order
    /// once the hole it was waiting on fills.
    fn drain_contiguous(&mut self, out: &mut Vec<Vec<u8>>) {
        self.buffer.drain(|bytes| out.push(bytes));
    }
}

/// What an unparseable RTP packet still said about itself in the leading octets
/// (RFC 3550 §5.1), which survive the loss of everything after them. The packet
/// leaves a permanent hole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnusablePacket {
    /// Its sequence number, where those octets arrived.
    sequence: Option<u16>,
    /// Its marker bit, where that octet arrived.
    ended_unit: Option<bool>,
}

impl UnusablePacket {
    fn read(packet: &[u8]) -> Self {
        Self {
            sequence: packet
                .get(RTP_SEQUENCE_BYTES)
                .and_then(|octets| octets.try_into().ok())
                .map(u16::from_be_bytes),
            ended_unit: packet
                .get(RTP_MARKER_BYTE)
                .map(|octet| octet & RTP_MARKER_BIT != 0),
        }
    }
}

/// Per-track mutable depacketisation state.
struct TrackState {
    kind: RtpMediaKind,
    config: CodecConfig,
    clock_rate: Timescale,
    /// RTP timestamp of the packets currently buffered in `cur_pkts` (the
    /// access unit still being assembled).
    cur_ts: Option<u32>,
    /// Packets accumulated for the current (not-yet-complete) RTP timestamp.
    cur_pkts: Vec<Vec<u8>>,
    /// Total bytes across `cur_pkts`, with the overhead of each NAL unit they hold — tracked incrementally so
    /// [`RtpStreamLimits::max_au_bytes`] can be enforced without re-summing the vec on
    /// every packet.
    cur_bytes: usize,
    /// RTP timestamp of an access unit already dropped: the packets that keep
    /// arriving under it are the rest of that unit, so they are discarded
    /// instead of reassembled into a partial sample.
    damaged_ts: Option<u32>,
    /// Which units the packets around a hole belong to.
    boundaries: UnitBoundaries,
    /// What is known of the start of the unit in `cur_pkts`.
    head: UnitHead,
    /// The parameter sets given so far, to tell whether a picture that lost its
    /// own can still be a random-access point.
    parameter_sets: TrackParameterSets,
    /// How the source sends the fields of an H.264 frame.
    fields: FieldPairing,
    /// Units held, in order, because the first of them may lack a field and the
    /// source has not shown it yet; at most [`MAX_REORDER_DEPTH`] and
    /// [`RtpStreamLimits::max_au_bytes`] together.
    undecided: VecDeque<ReceivedUnit>,
    /// Whether a received unit was dropped, and parameter sets with it.
    lost_a_unit: bool,
    /// The packets that could not be parsed, oldest first, until the hole each
    /// one leaves surfaces. Bounded by the reorder window, after which a hole's
    /// origin no longer matters.
    unusable: VecDeque<UnusablePacket>,
    /// Samples completed by a [`RtpStreamDepacketiser::push`] that then failed,
    /// handed out by the next call.
    carried: Vec<Sample>,
    /// Unwrapped 64-bit form of the most recently completed AU's timestamp.
    last_unwrapped: Option<u64>,
    epoch_near: Option<u64>,
    /// Unwrapped 64-bit form of this track's very first completed AU's
    /// timestamp — the anchor [`RtpStreamDepacketiser::sync_start_decode_times`]
    /// measures this track's RTCP SR offset against.
    first_unwrapped: Option<u64>,
    /// AUs awaiting their duration (filled in once the next AU's timestamp is
    /// known). More than one only for an audio packet that aggregates several
    /// AUs under one RTP timestamp (RFC 3640 §3.2.3.1).
    pending: Vec<PendingAu>,
    /// The timestamp of the audio group in `pending` when its first AUs were
    /// already released at the bound: the ones held then start later than it.
    split_group: Option<u64>,
    /// Last computed duration, reused for the final AU emitted by `flush`.
    /// Always non-zero once set; `0` means no real duration has been observed.
    last_duration: u32,
    /// Per-AU duration (in `clock_rate` ticks) declared by the stream's own
    /// codec config: H.264 SPS VUI timing with `fixed_frame_rate_flag`, or the
    /// AAC `AudioSpecificConfig` frame length. `None` when not declared.
    declared_duration: Option<u32>,
    /// Set once a wire timestamp has stepped backward (a B-frame reorder). From
    /// then on `pending` is a reorder window resolved by
    /// [`RtpStreamDepacketiser::resolve_window`].
    reordered: bool,
    /// Presentation timestamps of the reorder window and of recently resolved
    /// AUs, so an AU's presentation successor is found even when it was sent
    /// (and resolved) before it, keyed to the AU's wire index. Pruned below
    /// the oldest unresolved AU, and to the newest reorder window plus [`MAX_REORDER_DEPTH`] AUs in
    /// wire order.
    seen_pts: BTreeMap<u64, u64>,
    /// The caller's [`RtpStreamLimits`].
    limits: RtpStreamLimits,
    /// Wire-order index the next AU of this track takes.
    next_seq: u64,
    /// Largest number of wire-order positions by which an AU's presentation
    /// predecessor preceded it so far: the reorder window the track needs.
    au_window: usize,
    /// Smallest positive step seen between consecutive wire timestamps — the
    /// frame-period estimate used as the duration fallback when a step goes
    /// backward (a presentation reorder has no forward delta). `None` until
    /// such a step has been seen.
    min_positive_step: Option<i64>,
    /// This track's most recent RTCP Sender Report anchor, if any has been
    /// fed via [`RtpStreamDepacketiser::push_sender_report`].
    sr_anchor: Option<SrAnchor>,
    /// Whether the last source that showed it marked its unit ends: what a unit
    /// cut off in a source's first moments is judged by.
    marks_ends: Option<bool>,
    /// The last Sender Report of a source the track does not follow, set aside
    /// because the followed source reported its own: applied if it takes over.
    other_sr: Option<SenderReport>,
    /// Bounded reorder-buffer depth for this track (packets) — see
    /// [`RtpStreamLimits::reorder_depth`] / [`RtpStreamTrack::with_reorder_depth`].
    reorder_depth: usize,
    /// RFC 3550 §5.1 sequence-number tracking state (issue #779) — see the
    /// module docs' "Loss and reorder detection" section.
    seq: SeqState,
    /// Decode-timestamp derivation for video (see [`crate::dts_derive`]).
    dts: DtsDeriver,
    /// SPS/PPS known for this track (config plus in-band), to read
    /// `field_pic_flag` from slice headers.
    param_sets: AvcParamSets,
    /// A video track configured without its parameter sets, until an access
    /// unit brings them.
    awaits_parameter_sets: bool,
    /// Decode-step duration assignment for the emitted video samples.
    timing: DecodeStepDurations,
}

impl TrackState {
    fn unwrap(&self, ts: u32) -> u64 {
        match (self.last_unwrapped, self.epoch_near) {
            (None, Some(near)) => extend_near(near, ts)
                .and_then(|placed| u64::try_from(placed).ok())
                .unwrap_or_else(|| u64::from(ts)),
            (last, _) => unwrap_ts(last, ts),
        }
    }

    /// Bytes of the units held until the source shows how it sends fields.
    fn undecided_bytes(&self) -> usize {
        self.undecided.iter().map(|unit| unit.au.data.len()).sum()
    }

    /// Bytes of the AUs waiting for their time or duration.
    fn pending_bytes(&self) -> usize {
        self.pending.iter().map(|p| p.data.len()).sum()
    }

    /// Whether the AUs waiting are more than the caller allows.
    fn holds_too_much(&self) -> bool {
        self.pending.len() > self.limits.max_reorder_window
            || self.pending_bytes() > self.limits.max_au_bytes
    }

    /// Whether `unwrapped` is the timestamp of the audio group in `pending`.
    fn continues_group(&self, unwrapped: u64) -> bool {
        self.kind == RtpMediaKind::Aac
            && self
                .pending
                .first()
                .is_some_and(|p| self.split_group.unwrap_or(p.unwrapped_ts) == unwrapped)
    }

    /// Whether `unit` lost the first of two pictures; `None` while the source has
    /// not shown whether it sends two in a unit.
    fn lacks_a_picture(&self, unit: &ReceivedUnit) -> Option<bool> {
        match unit.head {
            UnitHead::Unproven | UnitHead::Delimited => self.fields.lacks_a_picture(unit.pictures),
            UnitHead::First => Some(unit.pictures == UnitPictures::CutField),
            _ => Some(false),
        }
    }

    /// Remember AU `seq`'s presentation time, forgetting the AUs that fell
    /// out of the reorder window plus [`MAX_REORDER_DEPTH`].
    fn remember_pts(&mut self, ts: u64, seq: u64) {
        self.seen_pts.insert(ts, seq);
        let seen_window = self
            .limits
            .max_reorder_window
            .saturating_add(MAX_REORDER_DEPTH);
        if self.seen_pts.len() > seen_window {
            let window = u64::try_from(seen_window).unwrap_or(u64::MAX);
            let oldest = seq.saturating_sub(window);
            self.seen_pts.retain(|_, &mut index| index > oldest);
        }
    }
}

/// One track's RTCP Sender Report wallclock anchor (RFC 3550 §6.4.1): the NTP
/// wallclock instant at which the sender's RTP clock read `rtp_ts`.
///
/// `rtp_ts` lives on the track's own unwrapped (wrap-counted, 64-bit) RTP
/// timeline: the SR's 32-bit timestamp is extended to the value nearest the
/// track's latest received timestamp (RFC 3550 App. A.1 style), so the distance
/// to any access unit stays exact however many `2^32` wraps lie between them.
struct SrAnchor {
    /// The source that reported it.
    ssrc: u32,
    /// NTP wallclock time, in seconds (32.32 fixed-point `ntp_msw`/`ntp_lsw`
    /// converted to `f64`).
    ntp_seconds: f64,
    /// The SR's RTP timestamp on the track's unwrapped timeline.
    rtp_ts: i64,
    /// `false` while the SR arrived before any timestamp of the track, so
    /// `rtp_ts` is still the bare wire value; the track's first access unit
    /// extends it.
    resolved: bool,
}

/// Sender Reports anchored two tracks of one session further apart in
/// wallclock than [`RtpStreamLimits::max_track_wall_skew`], so [`RtpStreamDepacketiser::try_sync_start_decode_times`]
/// refused to align them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallSkewExceeded {
    /// The wallclock spread between the earliest and latest anchored track.
    pub skew_seconds: f64,
}

/// Resolve one access unit's NTP wallclock instant from a track's SR anchor:
/// `wall(au) = anchor.ntp_seconds + (unwrapped_au_ts − unwrapped_anchor_ts) /
/// clock_rate` (RFC 3550 §6.4.1's NTP/RTP correlation, generalised from the
/// SR's own instant to any AU on the same RTP clock). `None` when the distance
/// is not representable.
fn wall_seconds(anchor: &SrAnchor, clock_rate: Timescale, au_unwrapped_ts: u64) -> Option<f64> {
    let rate = i128::from(clock_rate.get());
    if rate == 0 {
        return None;
    }
    let delta = i128::from(au_unwrapped_ts) - i128::from(anchor.rtp_ts);
    let whole = i32::try_from(delta.div_euclid(rate)).ok()?;
    let remainder = u32::try_from(delta.rem_euclid(rate)).ok()?;
    Some(anchor.ntp_seconds + f64::from(whole) + f64::from(remainder) / f64::from(clock_rate.get()))
}

/// Extend a 32-bit wire RTP timestamp to the 64-bit value nearest `reference`
/// on the same unwrapped timeline (RFC 3550 App. A.1 style). Signed, because a
/// report may name an instant just before the track's first access unit.
fn extend_near(reference: u64, wire: u32) -> Option<i64> {
    RTP_TIMESTAMP_SPACE.extend_near(i64::try_from(reference).ok()?, u64::from(wire))
}

/// An access unit read back from its packets, with what is known of its start
/// and the pictures it holds.
struct ReceivedUnit {
    au: ReassembledAu,
    head: UnitHead,
    pictures: UnitPictures,
}

/// An access unit whose duration is not yet known (waiting on the next AU's
/// timestamp).
struct PendingAu {
    unwrapped_ts: u64,
    is_sync: bool,
    data: Vec<u8>,
}

/// Stateful, timing- and config-aware RTP depayloader (see module docs).
pub struct RtpStreamDepacketiser {
    tracks: Vec<(TrackId, TrackState)>,
    /// Output buffered for the [`Stage`] adapter (media plane step 2e), which
    /// — unlike [`push`](Self::push)/[`flush`](Self::flush) — cannot return
    /// samples directly (drained via [`Stage::poll`] instead). Unused by the
    /// inherent API.
    stage_ready: VecDeque<Sample>,
    /// Loss/reorder signals raised by [`Self::push`]/[`Self::flush`],
    /// drained via [`Self::poll_loss_event`] — see the module docs' "Loss
    /// and reorder detection" section.
    loss_events: LossLog,
    rejected_sender_reports: u64,
    max_track_wall_skew: core::time::Duration,
}

/// The pending [`RtpLossEvent`]s, optionally capped by the caller: past the cap the oldest
/// event goes and is counted, never lost without trace.
#[derive(Debug)]
struct LossLog {
    events: VecDeque<RtpLossEvent>,
    max: NonZeroUsize,
    dropped: u64,
}

impl LossLog {
    fn new(max: NonZeroUsize) -> Self {
        Self {
            events: VecDeque::new(),
            max,
            dropped: 0,
        }
    }

    fn push_back(&mut self, event: RtpLossEvent) {
        if self.events.len() >= self.max.get() {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }

    fn discarded(&mut self, track_id: TrackId, discarded: impl IntoIterator<Item = Discarded>) {
        for more in discarded {
            if let Some(RtpLossEvent::SourcePacketsDiscarded {
                track_id: track,
                ssrc,
                packets,
            }) = self.events.back_mut()
                && (*track, *ssrc) == (track_id, more.ssrc)
            {
                *packets = packets.saturating_add(more.packets);
                continue;
            }
            self.push_back(RtpLossEvent::SourcePacketsDiscarded {
                track_id,
                ssrc: more.ssrc,
                packets: more.packets,
            });
        }
    }

    fn pop_front(&mut self) -> Option<RtpLossEvent> {
        self.events.pop_front()
    }
}

/// Unwrap a 32-bit wire RTP timestamp against the last unwrapped value.
///
/// RTP timestamps are a 32-bit field (RFC 3550 §5.1) that wraps every
/// `2^32` ticks. Given the previous unwrapped 64-bit value, this takes its
/// low 32 bits and computes
/// the wire-to-wire delta via a wrapping subtraction reinterpreted as a
/// signed 32-bit integer — the standard idiom for unwrapping any monotonic
/// counter that wraps modulo `2^N` (the same trick used for TCP sequence
/// numbers). That signed delta (forward *or* backward) is then added to the
/// full-width previous value.
///
/// This is exact for any single step whose true magnitude is within half the
/// wrap range (~13.6 hours at a 90 kHz clock) — i.e. any real packet
/// arrival, in order or mildly reordered, between two AUs. It cannot tell a
/// giant forward jump from an equally giant backward jump (an inherent
/// ambiguity of wraparound counters), but that distinction only matters at
/// magnitudes no real RTP stream produces between consecutive AUs.
fn unwrap_ts(prev: Option<u64>, ts: u32) -> u64 {
    let Some(prev) = prev else {
        return u64::from(ts);
    };
    extend_near(prev, ts).map_or(0, |unwrapped| unwrapped.max(0).cast_unsigned())
}

/// Narrow an unwrapped RTP media-clock value into the `i64` range
/// `Sample::timing` (`.dts`)/`Sample::timing` (`.pts`) carry (media plane step 2c). The unwrapped
/// clock is a `u64` accumulating whole `2^32` windows, so this only clamps at
/// values no real stream reaches (`i64::MAX` ticks is ~3 million years at
/// 90 kHz) — it makes the narrowing checked rather than a silent truncation.
fn to_ticks(uw: u64) -> i64 {
    uw.min(i64::MAX as u64) as i64
}

/// Per-AU duration, in `clock_rate` ticks, that the stream's own config
/// declares. Video: the SPS VUI frame period
/// (`crate::dts_derive::declared_frame_period`), used only after every observed
/// duration. AAC: `AudioSpecificConfig::samples_per_frame` scaled from the
/// ASC sampling rate to the RTP clock rate. `None` when nothing is declared.
fn declared_au_duration(
    kind: RtpMediaKind,
    config: &CodecConfig,
    clock_rate: Timescale,
) -> Option<u32> {
    let ticks = match (kind, config) {
        (RtpMediaKind::H264 | RtpMediaKind::H265, config) => {
            return crate::dts_derive::declared_frame_period(config, clock_rate);
        }
        (RtpMediaKind::Aac, CodecConfig::Aac { esds, .. }) => {
            let asc = broadcast_bitstream::aac_asc::AudioSpecificConfig::parse(
                esds.decoder_specific_info_data()?,
            )
            .ok()?;
            let rate = u64::from(asc.effective_sampling_frequency()?);
            if rate == 0 {
                return None;
            }
            let num = u64::from(asc.samples_per_frame()?) * u64::from(clock_rate);
            (num + (rate >> 1)) / rate
        }
        _ => return None,
    };
    u32::try_from(ticks).ok().filter(|&d| d > 0)
}

/// The reorder depth the stream's own SPS fixes, or `None` when it must be
/// observed. Audio never reorders.
fn declared_reorder_depth(kind: RtpMediaKind, config: &CodecConfig) -> Option<usize> {
    match kind {
        RtpMediaKind::H264 | RtpMediaKind::H265 => {
            crate::dts_derive::declared_reorder_depth(config)
        }
        _ => None,
    }
}

fn seed_param_sets(param_sets: &mut AvcParamSets, fields: &mut FieldPairing, config: &CodecConfig) {
    if let CodecConfig::Avc { config, .. } = config {
        for nal in config
            .config
            .sps
            .iter()
            .map(|n| n.get())
            .chain(config.config.pps.iter().map(|n| n.get()))
        {
            param_sets.observe_nal(nal);
            fields.observe_nal(nal);
        }
    }
}

fn sample_is_field_picture(param_sets: &mut AvcParamSets, sample: &Sample) -> bool {
    broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
        .map(|nals| matches!(param_sets.classify_nals(nals), AvcPicture::Field(_)))
        .unwrap_or(false)
}

/// The configuration `au` completes, for a track that waits for one.
fn in_band_config(st: &TrackState, au: &[u8]) -> Option<CodecConfig> {
    let mut config = st.awaits_parameter_sets.then(|| st.config.clone())?;
    crate::nal_params::complete_config_from(&mut config, au).then_some(config)
}

/// Take the reorder depth from the first access unit that carries the
/// parameter sets, for a video track whose configuration came without them.
/// The configuration itself stays the caller's to set.
fn learn_in_band_reorder_depth(
    st: &mut TrackState,
    sample: &Sample,
    out: &mut Vec<Sample>,
    exceeded: &mut Vec<DepthExceeded>,
) {
    let Some(config) = in_band_config(st, &sample.data) else {
        return;
    };
    st.awaits_parameter_sets = false;
    if let Some(depth) = declared_reorder_depth(st.kind, &config) {
        let period = known_duration(st).map(i64::from);
        st.dts.restart(depth, period, out, exceeded);
    }
}

fn awaits_parameter_sets(kind: RtpMediaKind, config: &CodecConfig) -> bool {
    kind.is_video() && !crate::nal_params::video_config_is_complete(config)
}

/// Run a track's freshly emitted samples through its decode-timestamp
/// derivation (video only; see [`crate::dts_derive`]).
fn derive_dts(
    st: &mut TrackState,
    loss_events: &mut LossLog,
    track_id: TrackId,
    raw: Vec<Sample>,
    finish: bool,
) -> Vec<Sample> {
    if st.kind == RtpMediaKind::Aac {
        return raw;
    }
    let period = known_duration(st).map(i64::from);
    let mut out = Vec::with_capacity(raw.len());
    let mut exceeded = Vec::new();
    for s in raw {
        learn_in_band_reorder_depth(st, &s, &mut out, &mut exceeded);
        let period = known_duration(st).map(i64::from);
        if sample_is_field_picture(&mut st.param_sets, &s) {
            st.dts.declare_field_coded();
        }
        st.dts.feed(s, period, &mut out, &mut exceeded);
        if st.dts.held_bytes() > st.limits.max_au_bytes {
            st.dts.release_held(period, &mut out, &mut exceeded);
        }
    }
    if finish {
        st.dts.finish(period, &mut out, &mut exceeded);
    }
    for e in exceeded {
        loss_events.push_back(RtpLossEvent::ReorderDepthExceeded {
            track_id,
            depth: e.depth,
            pts: e.pts,
            dts: e.dts,
        });
    }
    if st.reordered {
        let mut timed = Vec::with_capacity(out.len());
        for s in out {
            st.timing.push(s, &mut timed);
            while st.timing.held_bytes() > st.limits.max_au_bytes {
                st.timing.release_oldest(&mut timed);
            }
        }
        if finish {
            st.timing.finish(&mut timed);
        }
        timed
    } else {
        out
    }
}

/// Round-to-nearest bias for a truncating float-to-integer cast.
const ROUND_TO_NEAREST_BIAS: f64 = 0.5;

/// The truthful per-AU duration for a track, in order: the last real
/// per-AU duration, the smallest positive timestamp step seen, then the
/// stream's declared frame timing (AAC prefers the declared frame length to a
/// step, which spans a whole aggregated packet). `None` when none of these exist; the
/// caller must then not invent one.
fn known_duration(st: &TrackState) -> Option<u32> {
    if st.last_duration != 0 {
        return Some(st.last_duration);
    }
    if st.kind == RtpMediaKind::Aac && st.declared_duration.is_some() {
        return st.declared_duration;
    }
    if let Some(p) = st.min_positive_step
        && let Ok(p) = u32::try_from(p)
        && p > 0
    {
        return Some(p);
    }
    st.declared_duration
}

impl RtpStreamDepacketiser {
    /// Build a depayloader for the given tracks (kind, config, clock rate),
    /// bounded by the caller's `limits`.
    pub fn new(tracks: Vec<RtpStreamTrack>, limits: RtpStreamLimits) -> Self {
        let tracks = tracks
            .into_iter()
            .map(|t| {
                let declared_duration = declared_au_duration(t.kind, &t.config, t.clock_rate);
                let reorder_depth = declared_reorder_depth(t.kind, &t.config);
                let awaits_parameter_sets = awaits_parameter_sets(t.kind, &t.config);
                let mut param_sets = AvcParamSets::new();
                let mut fields = FieldPairing::default();
                seed_param_sets(&mut param_sets, &mut fields, &t.config);
                let mut parameter_sets = TrackParameterSets::default();
                parameter_sets.configure(&t.config);
                (
                    t.track_id,
                    TrackState {
                        kind: t.kind,
                        config: t.config,
                        clock_rate: t.clock_rate,
                        cur_ts: None,
                        cur_pkts: Vec::new(),
                        cur_bytes: 0,
                        damaged_ts: None,
                        boundaries: UnitBoundaries::new(),
                        head: UnitHead::First,
                        parameter_sets,
                        fields,
                        undecided: VecDeque::new(),
                        lost_a_unit: false,
                        unusable: VecDeque::new(),
                        carried: Vec::new(),
                        last_unwrapped: None,
                        epoch_near: None,
                        first_unwrapped: None,
                        pending: Vec::new(),
                        split_group: None,
                        last_duration: 0,
                        declared_duration,
                        reordered: false,
                        seen_pts: BTreeMap::new(),
                        limits,
                        next_seq: 0,
                        au_window: 0,
                        min_positive_step: None,
                        sr_anchor: None,
                        marks_ends: None,
                        other_sr: None,
                        reorder_depth: t.reorder_depth.unwrap_or(limits.reorder_depth),
                        seq: SeqState::new(limits.source),
                        dts: DtsDeriver::new(reorder_depth),
                        param_sets,
                        awaits_parameter_sets,
                        timing: DecodeStepDurations::new(limits.max_reorder_window),
                    },
                )
            })
            .collect();
        Self {
            tracks,
            stage_ready: VecDeque::new(),
            loss_events: LossLog::new(limits.max_loss_events),
            rejected_sender_reports: 0,
            max_track_wall_skew: limits.max_track_wall_skew,
        }
    }

    /// Build the [`TrackSpec`]s (timescale = `clock_rate`) for init-segment
    /// construction.
    pub fn track_specs(&self) -> Vec<TrackSpec> {
        self.tracks
            .iter()
            .map(|(id, st)| TrackSpec::new(*id, st.clock_rate, st.config.clone()))
            .collect()
    }

    /// Replace the codec configuration carried for one track (used by callers
    /// that learn dimensions from an in-band parameter set after SETUP).
    pub fn set_track_config(&mut self, track_id: TrackId, config: CodecConfig) {
        if let Some((_, st)) = self.tracks.iter_mut().find(|(id, _)| *id == track_id) {
            st.declared_duration = declared_au_duration(st.kind, &config, st.clock_rate);
            st.dts
                .set_declared(declared_reorder_depth(st.kind, &config));
            seed_param_sets(&mut st.param_sets, &mut st.fields, &config);
            st.parameter_sets.configure(&config);
            st.awaits_parameter_sets = awaits_parameter_sets(st.kind, &config);
            st.config = config;
        }
    }

    fn state(&mut self, track_id: TrackId) -> Option<&mut TrackState> {
        self.tracks
            .iter_mut()
            .find(|(id, _)| *id == track_id)
            .map(|(_, st)| st)
    }

    /// How many loss/reorder signals the cap given to [`Self::new`] discarded.
    pub fn dropped_loss_events(&self) -> u64 {
        self.loss_events.dropped
    }

    /// Drain the next pending loss/reorder signal, if any (FIFO across every
    /// track) — see the module docs' "Loss and reorder detection" section.
    /// A clean stream never produces one.
    pub fn poll_loss_event(&mut self) -> Option<RtpLossEvent> {
        self.loss_events.pop_front()
    }

    /// Feed one RTCP Sender Report (RFC 3550 §6.4.1) for `track_id`, anchoring
    /// this track's wallclock for [`Self::sync_start_decode_times`]. Replaces
    /// any previous anchor for the track (the most recent SR wins); unknown
    /// `track_id`s are silently ignored, matching [`Self::push`].
    ///
    /// Once the followed source has sent a report, one of another SSRC no longer
    /// replaces it: its NTP and RTP clocks are another sender's. It is applied if
    /// that source takes over. Until then a report of any SSRC counts, because
    /// some senders state another SSRC in RTCP than in RTP.
    pub fn push_sender_report(&mut self, track_id: TrackId, sr: SenderReport) {
        let unsynchronised = sr.ntp_msw == 0 && sr.ntp_lsw == 0;
        let Some(st) = self.state(track_id) else {
            return;
        };
        if unsynchronised {
            self.rejected_sender_reports += 1;
            return;
        }
        let followed = st.seq.source.current();
        let anchored_by = st.sr_anchor.as_ref().map(|anchor| anchor.ssrc);
        if followed.is_some() && followed == anchored_by && followed != Some(sr.ssrc.get()) {
            st.other_sr = Some(sr);
            return;
        }
        Self::anchor(st, &sr);
    }

    /// Anchor the track's wallclock on `sr`.
    fn anchor(st: &mut TrackState, sr: &SenderReport) {
        let ntp_seconds = f64::from(sr.ntp_msw) + f64::from(sr.ntp_lsw) / NTP_FRACTION_SCALE;
        let reference = match st.cur_ts {
            Some(cur) => Some(st.unwrap(cur)),
            None => st.last_unwrapped,
        };
        st.sr_anchor = Some(SrAnchor {
            ssrc: sr.ssrc.get(),
            ntp_seconds,
            rtp_ts: reference
                .and_then(|r| extend_near(r, sr.rtp_timestamp))
                .unwrap_or_else(|| i64::from(sr.rtp_timestamp)),
            resolved: reference.is_some(),
        });
    }

    /// How many Sender Reports [`Self::push_sender_report`] ignored because
    /// their NTP timestamp was zero (RFC 3550 §6.4.1: the sender's clock is not
    /// synchronised, so the report maps nothing to wallclock).
    #[must_use]
    pub fn rejected_sender_reports(&self) -> u64 {
        self.rejected_sender_reports
    }

    /// Parse `bytes` as a single RTCP Sender Report (RFC 3550 §6.4.1) and feed
    /// it to [`Self::push_sender_report`]. Anything that isn't a parseable SR
    /// (a Receiver Report, a different compound-packet member) is used for
    /// nothing — this is a convenience wrapper for callers holding raw RTCP
    /// bytes off the wire, not a general RTCP dispatcher; except a Goodbye
    /// (RFC 3550 §6.6): when it names the source the track follows, the next packet
    /// of another source takes its place without probation, and what the source
    /// that said goodbye still sends is delivered; a source on probation that
    /// says it is forgotten.
    ///
    /// Returns whether the datagram is structurally valid RTCP at all: every
    /// sub-packet's header and declared length inside the datagram, in the
    /// order they appear. Malformed bytes return `false`, so a caller can
    /// report a control packet it could not use instead of losing it
    /// silently. The RFC 3550 §6.1 "a compound packet starts with SR or RR"
    /// rule is deliberately *not* applied: a Reduced-Size RTCP packet
    /// (RFC 5506) may lead with anything, and it is still valid.
    pub fn push_rtcp(&mut self, track_id: TrackId, bytes: &[u8]) -> bool {
        if let Ok(sr) = SenderReport::parse(bytes) {
            self.push_sender_report(track_id, sr);
        }
        let well_formed = rtcp_well_formed(bytes);
        if well_formed && let Some((_, st)) = self.tracks.iter_mut().find(|(id, _)| *id == track_id)
        {
            for ssrc in rtcp_goodbyes(bytes) {
                self.loss_events
                    .discarded(track_id, st.seq.source.bye(ssrc));
            }
        }
        well_formed
    }

    /// Compute the `start_decode_time` (in each track's own `clock_rate`
    /// ticks) that rebases every SR-anchored track onto one common wallclock,
    /// preserving their real inter-track offset (issue #722; RFC 3550
    /// §6.4.1). The earliest anchored track's first sample becomes the
    /// origin (`start_decode_time = 0`); every other anchored track's
    /// `start_decode_time` is its first sample's wallclock distance from
    /// that origin, converted to its own clock rate.
    ///
    /// Returns an empty `Vec` — the v1 opt-out — unless at least two tracks
    /// have both received a Sender Report ([`Self::push_sender_report`]) and
    /// emitted a first sample. A track absent from the returned `Vec` (no
    /// anchor, or fewer than two anchored tracks overall) keeps the existing
    /// independent-rebase-to-0 behaviour: the caller should only apply the
    /// returned `start_decode_time` to tracks it names.
    pub fn sync_start_decode_times(&self) -> Vec<(TrackId, u64)> {
        self.try_sync_start_decode_times().unwrap_or_default()
    }

    /// [`Self::sync_start_decode_times`] that reports the one refusal that is
    /// not "not enough anchored tracks": the anchored tracks' wallclocks are
    /// further apart than the caller's bound, which means a wrong NTP clock on one of them.
    ///
    /// # Errors
    /// [`WallSkewExceeded`] with the offending spread.
    pub fn try_sync_start_decode_times(
        &self,
    ) -> core::result::Result<Vec<(TrackId, u64)>, WallSkewExceeded> {
        let anchored: Vec<(TrackId, f64, Timescale)> = self
            .tracks
            .iter()
            .filter_map(|(id, st)| {
                let anchor = st.sr_anchor.as_ref()?;
                let first_ts = st.first_unwrapped?;
                let wall = wall_seconds(anchor, st.clock_rate, first_ts)?;
                Some((*id, wall, st.clock_rate))
            })
            .collect();
        if anchored.len() <= 1 {
            return Ok(Vec::new());
        }
        let origin = anchored
            .iter()
            .map(|(_, wall, _)| *wall)
            .fold(f64::INFINITY, f64::min);
        let latest = anchored
            .iter()
            .map(|(_, wall, _)| *wall)
            .fold(f64::NEG_INFINITY, f64::max);
        if latest - origin > self.max_track_wall_skew.as_secs_f64() {
            return Err(WallSkewExceeded {
                skew_seconds: latest - origin,
            });
        }
        Ok(anchored
            .into_iter()
            .map(|(id, wall, clock_rate)| {
                let raw_ticks = ((wall - origin) * f64::from(clock_rate.get())).max(0.0);
                // `f64::round` is a `std`-only inherent method (it needs
                // libm), unavailable in this crate's `no_std` core build —
                // round-half-up via a truncating cast instead, which is
                // exact for `round()`'s behaviour given `raw_ticks >= 0.0`.
                let ticks = (raw_ticks + ROUND_TO_NEAREST_BIAS) as u64;
                (id, ticks)
            })
            .collect())
    }

    /// Feed one RTP packet for `track_id`. Returns any [`Sample`]s that
    /// became fully timed as a result (zero, one — the AU this packet
    /// completed — the previous AU emitted with its now-known duration; or
    /// several, when a reordered run finishes draining — see the module
    /// docs' "Loss and reorder detection" section). Unknown `track_id`s are
    /// silently ignored (return an empty `Vec`).
    ///
    /// The sequence number is checked before anything else: an in-order or
    /// legally-duplicate/reordered-within-window packet is handled as
    /// before; a genuine gap drops any access unit under construction and
    /// records [`RtpLossEvent::SequenceGap`] (drained via
    /// [`Self::poll_loss_event`]) instead of silently reassembling a run
    /// missing a fragment.
    ///
    /// A **resync** (RFC 3550 §A.1: the source's sequence numbering moved,
    /// e.g. an RTSP seek or a restart that kept its SSRC) first emits every
    /// complete AU the reorder window still holds (those whose duration cannot
    /// be resolved are reported as [`RtpLossEvent::DroppedAccessUnit`]), then
    /// drops the in-progress AU and re-establishes the timestamp origin and
    /// the reorder state, because the
    /// RTP timestamp clock is unrelated across the seam (§5.1 — the origin
    /// is random per source instance). No `SequenceGap` is raised: nothing
    /// was lost, the sender simply renumbered.
    pub fn push(&mut self, track_id: TrackId, rtp_packet: &[u8]) -> Result<Vec<Sample>> {
        let RtpStreamDepacketiser {
            tracks,
            loss_events,
            ..
        } = self;
        let hdr = match parse_rtp_header(rtp_packet) {
            Ok(hdr) => hdr,
            Err(err) => {
                if let Some((_, st)) = tracks.iter_mut().find(|(id, _)| *id == track_id) {
                    if st.unusable.len() > st.reorder_depth {
                        st.unusable.pop_front();
                    }
                    st.unusable.push_back(UnusablePacket::read(rtp_packet));
                }
                return Err(err);
            }
        };
        let Some((_, st)) = tracks.iter_mut().find(|(id, _)| *id == track_id) else {
            return Ok(Vec::new());
        };

        let admission = st
            .seq
            .source
            .admit(hdr.ssrc, hdr.sequence, || rtp_packet.to_vec());
        loss_events.discarded(track_id, admission.discarded);
        match admission.verdict {
            Verdict::First => {
                st.seq.begin_source(hdr.ssrc, hdr.sequence);
                Self::push_followed(st, loss_events, track_id, rtp_packet)
            }
            Verdict::Current => Self::push_followed(st, loss_events, track_id, rtp_packet),
            Verdict::Switch(takeover) => Self::take_over(st, loss_events, track_id, takeover),
            _ => Ok(Vec::new()),
        }
    }

    /// End the followed source as at [`Self::flush`]: every unit it still
    /// holds comes out first. The source that takes over follows with the
    /// packets held of it, its units ordered and timed anew; its first
    /// timestamp takes the 2^32 epoch nearest the old source's last (as
    /// `unwrap_ts` always has), so a sender sharing the old clock goes on
    /// without a step, and the stream's start stays where it was.
    fn take_over(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        takeover: Takeover<Vec<u8>>,
    ) -> Result<Vec<Sample>> {
        let mut out = Vec::new();
        let mut result = Self::resolve_holes(st, loss_events, track_id, &mut out);
        Self::end_open_unit(st, loss_events, track_id, &mut out, true);
        result = result
            .and(Self::deliver_decided(
                st,
                loss_events,
                track_id,
                &mut out,
                true,
            ))
            .and(Self::drain_pending(st, loss_events, track_id, &mut out));
        let mut samples = derive_dts(st, loss_events, track_id, out, true);
        let anchor = st.sr_anchor.take_if(|anchor| anchor.ssrc == takeover.ssrc);
        let (epoch, first) = (st.last_unwrapped.or(st.epoch_near), st.first_unwrapped);
        Self::restart_timeline(st, loss_events, track_id);
        st.sr_anchor = anchor;
        st.epoch_near = epoch;
        st.first_unwrapped = first;
        st.marks_ends = st.boundaries.marks_ends().or(st.marks_ends);
        st.boundaries = UnitBoundaries::new();
        if takeover.resumes {
            st.boundaries.lost(1, None);
        }
        st.damaged_ts = None;
        st.unusable.clear();
        st.fields.restart();
        if let Some(first) = takeover
            .held
            .first()
            .and_then(|packet| parse_rtp_header(packet).ok())
        {
            st.seq.begin_source(first.ssrc, first.sequence);
        }
        for packet in &takeover.held {
            match Self::push_followed(st, loss_events, track_id, packet) {
                Ok(more) => samples.extend(more),
                Err(err) => result = result.and(Err(err)),
            }
        }
        if let Some(sr) = st.other_sr.take_if(|sr| sr.ssrc.get() == takeover.ssrc) {
            Self::anchor(st, &sr);
        }
        Self::hand_out(st, samples, result)
    }

    /// Forget what the timestamps so far say: the next source's clock has no
    /// relation to them (RFC 3550 §5.1), so its units are timed as those of a
    /// stream's start. Units still waiting for a duration are told dropped.
    /// A takeover then sets `epoch_near` and `first_unwrapped` back, see
    /// [`Self::take_over`].
    fn restart_timeline(st: &mut TrackState, loss_events: &mut LossLog, track_id: TrackId) {
        let count = st.pending.len();
        Self::drop_oldest(st, loss_events, track_id, count);
        st.split_group = None;
        st.last_unwrapped = None;
        st.epoch_near = None;
        st.first_unwrapped = None;
        st.sr_anchor = None;
        st.reordered = false;
        st.seen_pts.clear();
        st.au_window = 0;
        st.min_positive_step = None;
    }

    /// Discard the oldest `count` AUs waiting for their time, one report each.
    fn drop_oldest(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        count: usize,
    ) {
        for p in st.pending.drain(..count) {
            loss_events.push_back(RtpLossEvent::DroppedAccessUnit {
                track_id,
                pts: to_ticks(p.unwrapped_ts),
            });
        }
    }

    /// Emit the AUs waiting in one audio group, `each` ticks apart. Returns
    /// where the next AU of the group starts.
    fn release_spaced(st: &mut TrackState, each: u32, out: &mut Vec<Sample>) -> Result<u64> {
        let mut at = st.pending.first().map_or(0, |p| p.unwrapped_ts);
        for p in st.pending.drain(..) {
            let ts = to_ticks(at);
            out.push(Sample::new(
                p.data,
                Some(ts),
                Some(ts),
                Some(each),
                p.is_sync,
            )?);
            at = at.saturating_add(u64::from(each));
        }
        Ok(at)
    }

    /// Add an AU to the audio group in `pending`, after releasing what is held
    /// of the group if the AU would take it past the caller's bounds.
    fn extend_group(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        unwrapped: u64,
        au: ReassembledAu,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        let mut start = st.pending.first().map_or(unwrapped, |p| p.unwrapped_ts);
        let is_full = st.pending.len() >= st.limits.max_reorder_window
            || st.pending_bytes().saturating_add(au.data.len()) > st.limits.max_au_bytes;
        if is_full {
            match known_duration(st) {
                Some(each) => {
                    start = Self::release_spaced(st, each, out)?;
                    st.split_group = Some(unwrapped);
                }
                None => {
                    let count = st.pending.len();
                    Self::drop_oldest(st, loss_events, track_id, count);
                }
            }
        }
        st.pending.push(PendingAu {
            unwrapped_ts: start,
            is_sync: au.is_sync,
            data: au.data,
        });
        st.next_seq += 1;
        Ok(())
    }

    /// Declare every hole the reorder buffer still waits for lost.
    fn resolve_holes(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        let mut result = Ok(());
        while let Some((expected, got, released)) = st.seq.force_resolve() {
            let ssrc = st.seq.ssrc;
            Self::note_gap(st, loss_events, track_id, ssrc, expected, got);
            result = result.and(Self::push_all(st, loss_events, track_id, released, out));
        }
        result
    }

    /// One packet of the source being followed.
    fn push_followed(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        rtp_packet: &[u8],
    ) -> Result<Vec<Sample>> {
        let hdr = parse_rtp_header(rtp_packet)?;
        let adm = st.seq.admit_followed(st.reorder_depth, &hdr, rtp_packet);
        let mut out = Vec::new();
        if adm.predates_source
            && !hdr.payload.is_empty()
            && st.boundaries.predates_first_unit(hdr.timestamp, hdr.marker)
        {
            st.head = UnitHead::Unproven;
        }
        if adm.resynced {
            // The AU under construction straddles the seam (its later
            // fragments belong to a different numbering run), so it is
            // known-broken: drop it rather than hand a merged, malformed
            // sample downstream. The timestamp origin is re-established
            // from this packet, so the new run's samples start a fresh,
            // continuous timeline instead of inheriting a delta computed
            // across the discontinuity (`unwrap_ts` cannot know the two
            // runs' clocks are unrelated — RFC 3550 §5.1).
            // The packet before this one armed §A.1's `bad_seq` and was
            // discarded: that is one packet known to be missing.
            let armed = st.seq.armed.take();
            Self::drop_open_unit(st, loss_events, track_id);
            let mut held = Vec::new();
            Self::deliver_decided(st, loss_events, track_id, &mut held, true)?;
            Self::drain_pending(st, loss_events, track_id, &mut held)?;
            st.damaged_ts = None;
            st.unusable.clear();
            st.boundaries = UnitBoundaries::new();
            if let Some((timestamp, marker)) = armed {
                st.boundaries
                    .lost(1, Some(marker || timestamp != hdr.timestamp));
            }
            Self::restart_timeline(st, loss_events, track_id);
            let mut flushed = derive_dts(st, loss_events, track_id, held, true);
            let result = Self::push_all(st, loss_events, track_id, adm.released, &mut out);
            flushed.extend(derive_dts(st, loss_events, track_id, out, false));
            return Self::hand_out(st, flushed, result);
        }
        if let Some((expected, got)) = adm.gap {
            Self::note_gap(st, loss_events, track_id, hdr.ssrc, expected, got);
        }
        let result = Self::push_all(st, loss_events, track_id, adm.released, &mut out);
        let samples = derive_dts(st, loss_events, track_id, out, false);
        Self::hand_out(st, samples, result)
    }

    /// Return `samples`, or keep them for the next call when this one fails.
    fn hand_out(
        st: &mut TrackState,
        samples: Vec<Sample>,
        result: Result<()>,
    ) -> Result<Vec<Sample>> {
        let samples = if st.carried.is_empty() {
            samples
        } else {
            let mut all = core::mem::take(&mut st.carried);
            all.extend(samples);
            all
        };
        match result {
            Ok(()) => Ok(samples),
            Err(err) => {
                st.carried = samples;
                Err(err)
            }
        }
    }

    /// Accumulate every packet of a released run, returning the first failure.
    fn push_all(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        packets: Vec<Vec<u8>>,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        let mut result = Ok(());
        for packet in packets {
            let pushed = Self::push_one(st, loss_events, track_id, packet, out);
            result = result.and(pushed);
        }
        result
    }

    /// Declare the packets `expected..got` lost: the open unit is damaged, and
    /// the next packet decides about its own.
    fn note_gap(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        ssrc: u32,
        expected: u16,
        got: u16,
    ) {
        loss_events.push_back(RtpLossEvent::SequenceGap {
            track_id,
            ssrc,
            expected,
            got,
        });
        Self::drop_open_unit(st, loss_events, track_id);
        let lost = got.wrapping_sub(expected);
        let last_ended_unit = Self::last_lost_ended_unit(st, lost, got);
        st.boundaries.lost(lost, last_ended_unit);
    }

    /// Whether the last of the `lost` packets before `got` ended its unit, when
    /// it is one that arrived unusable. A packet that did not even show its
    /// sequence number is taken for the hole only when the hole is one packet.
    fn last_lost_ended_unit(st: &mut TrackState, lost: u16, got: u16) -> Option<bool> {
        let last = got.wrapping_sub(1);
        let found = st
            .unusable
            .iter()
            .position(|packet| packet.sequence == Some(last))
            .or_else(|| {
                (lost == 1)
                    .then(|| st.unusable.iter().position(|p| p.sequence.is_none()))
                    .flatten()
            });
        let ended_unit = found
            .and_then(|at| st.unusable.remove(at))
            .and_then(|packet| packet.ended_unit);
        st.unusable.retain(|packet| {
            packet.sequence.is_none_or(|sequence| {
                RTP_SEQUENCE_SPACE.signed(u64::from(got), u64::from(sequence)) > 0
            })
        });
        ended_unit
    }

    /// Discard the unit under construction and whatever else arrives of it.
    fn drop_open_unit(st: &mut TrackState, loss_events: &mut LossLog, track_id: TrackId) {
        let Some(ts) = st.cur_ts.take() else {
            return;
        };
        st.cur_pkts.clear();
        st.cur_bytes = 0;
        Self::drop_unit(st, loss_events, track_id, ts);
    }

    /// Report the unit of `ts` as dropped, once, and discard the rest of it. Its
    /// timestamp still measures the unit before it, when nothing else has yet.
    fn drop_unit(st: &mut TrackState, loss_events: &mut LossLog, track_id: TrackId, ts: u32) {
        if let (None, Some(last)) = (known_duration(st), st.last_unwrapped) {
            let step = st.unwrap(ts).saturating_sub(last);
            st.last_duration = u32::try_from(step).unwrap_or(0);
        }
        st.lost_a_unit = true;
        if st.damaged_ts.replace(ts) != Some(ts) {
            loss_events.push_back(RtpLossEvent::DroppedAccessUnit {
                track_id,
                pts: to_ticks(st.unwrap(ts)),
            });
        }
    }

    /// End the unit under construction where its source ends: damaged when it is
    /// known to lack its last packet, complete otherwise. While no source of the
    /// track has shown whether it marks its unit ends, `interrupted` decides:
    /// another source cut this one off.
    fn end_open_unit(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
        interrupted: bool,
    ) {
        let marks_ends = st.boundaries.marks_ends().or(st.marks_ends);
        if st.cur_ts.is_some() && marks_ends.unwrap_or(interrupted) {
            Self::drop_open_unit(st, loss_events, track_id);
        } else if st.cur_ts.is_some() {
            Self::drain_complete_or_discard(st, loss_events, track_id, out);
            st.damaged_ts = st.cur_ts.take();
        }
    }

    /// The original single-packet accumulation logic (RTP timestamp /
    /// marker-bit AU boundaries, [`RtpStreamLimits::max_au_bytes`]) — factored out so
    /// [`Self::push`] can feed it zero, one, or many packets released by
    /// [`SeqState::admit`] in a single call (a drained reordered run). Only
    /// [`Error::BufferCapExceeded`] escapes as a hard error; a reassembly
    /// failure is caught by [`Self::drain_complete_or_discard`] instead, so
    /// one bad packet in a released batch never aborts the packets after it.
    fn push_one(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        rtp_packet: Vec<u8>,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        let hdr = parse_rtp_header(&rtp_packet)?;
        let ts = hdr.timestamp;
        // `hdr` borrows the packet, which is moved into the AU buffer below.
        let marker = hdr.marker;
        if hdr.payload.is_empty() && !(marker && st.cur_ts == Some(ts)) {
            // No media, and no word on which unit it is of; but it has a sequence
            // number, which must not look like a hole inside the open unit.
            return match st.cur_ts {
                Some(open) => Self::accumulate(st, rtp_packet, open, false, 0),
                None => Ok(()),
            };
        }
        let start = match st.kind {
            RtpMediaKind::H264 => h264::unit_start(hdr.payload),
            RtpMediaKind::H265 => h265::unit_start(hdr.payload),
            RtpMediaKind::Aac => aac::unit_start(hdr.payload),
        };
        let units_overhead = match st.kind {
            RtpMediaKind::H264 => h264::nal_units(hdr.payload),
            RtpMediaKind::H265 => h265::nal_units(hdr.payload),
            RtpMediaKind::Aac => 0,
        }
        .saturating_mul(NAL_UNIT_OVERHEAD);
        let head = st.boundaries.received(ts, marker, start);
        if head == UnitHead::Lost || (head == UnitHead::Unproven && !st.kind.is_video()) {
            Self::drop_unit(st, loss_events, track_id, ts);
        }

        // A packet of a unit already dropped still carries that unit's
        // timestamp: it is dropped with it.
        if let Some(damaged) = st.damaged_ts {
            if damaged != ts {
                st.damaged_ts = None;
            } else {
                if marker {
                    st.damaged_ts = None;
                }
                return Ok(());
            }
        }

        // A timestamp change while packets are buffered means the previous
        // timestamp's packets already form a complete AU (defensive: covers
        // a dropped/missing marker bit).
        if let Some(cur) = st.cur_ts
            && cur != ts
            && !st.cur_pkts.is_empty()
        {
            Self::drain_complete_or_discard(st, loss_events, track_id, out);
        }
        if st.cur_pkts.is_empty() {
            st.head = head;
        }
        st.cur_ts = Some(ts);
        Self::accumulate(st, rtp_packet, ts, marker, units_overhead)?;

        // The marker bit ends an AU immediately for both payload formats
        // (RFC 6184 §5.1 for H.264, RFC 3640 §3.1 for AAC). Draining here
        // rather than waiting for the next packet's timestamp change keeps a
        // completed AU out of the accumulator a lost packet later would
        // discard.
        if marker {
            Self::drain_complete_or_discard(st, loss_events, track_id, out);
            st.cur_ts = None;
        }
        Ok(())
    }

    /// Add a packet to the open unit, the one of timestamp `ts`.
    fn accumulate(
        st: &mut TrackState,
        rtp_packet: Vec<u8>,
        ts: u32,
        marker: bool,
        units_overhead: usize,
    ) -> Result<()> {
        st.cur_bytes = st
            .cur_bytes
            .saturating_add(rtp_packet.len())
            .saturating_add(units_overhead);
        st.cur_pkts.push(rtp_packet);

        // Runaway AU — a dropped final FU-A fragment or a marker bit that
        // never arrives would otherwise grow `cur_pkts` forever (see
        // `RtpStreamLimits::max_au_bytes`). Drop the partial unit with the rest
        // of its packets; the next unit starts afresh.
        if st.cur_bytes > st.limits.max_au_bytes {
            st.cur_pkts.clear();
            st.cur_bytes = 0;
            st.cur_ts = None;
            st.damaged_ts = (!marker).then_some(ts);
            return Err(Error::BufferCapExceeded {
                what: "RTP access-unit reassembly",
                cap: st.limits.max_au_bytes,
            });
        }
        Ok(())
    }

    /// [`Self::drain_complete`], but a reassembly failure — e.g. the packet
    /// resumed on after a [`RtpLossEvent::SequenceGap`] turns out to be an
    /// FU-A continuation fragment with no preceding start fragment in this
    /// run (RFC 6184 §5.8) — is caught and recorded as
    /// [`RtpLossEvent::DamagedAccessUnit`] instead of propagated:
    /// `drain_complete` already resets the accumulator
    /// (`core::mem::take`) before attempting reassembly, so there is no
    /// inconsistent state to clean up, and a stream that is actively
    /// recovering from loss must not have that recovery itself abort the
    /// caller's processing of any packets still to come.
    fn drain_complete_or_discard(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
    ) {
        let ts = st.cur_ts;
        let emitted = Self::drain_complete(st, loss_events, track_id, out);
        if emitted.is_err() {
            loss_events.push_back(RtpLossEvent::DamagedAccessUnit { track_id });
        }
        if let (Some(ts), Ok(0) | Err(_)) = (ts, emitted) {
            st.lost_a_unit = true;
            loss_events.push_back(RtpLossEvent::DroppedAccessUnit {
                track_id,
                pts: to_ticks(st.unwrap(ts)),
            });
        }
    }

    /// Flush a track at end-of-stream: reassemble any buffered packets, and
    /// emit the final pending AU using the last-known duration (there is no
    /// following AU to measure a real delta against).
    ///
    /// First forces a decision on anything still sitting in the reorder
    /// buffer awaiting a hole that never filled — end of stream is exactly
    /// as final as the buffer's bound being reached mid-stream (see
    /// `SeqState::force_resolve`); without this, a fragment run missing
    /// its still-buffered continuation would sit invisibly in the reorder
    /// buffer forever while `cur_pkts` (missing that fragment) got wrongly
    /// flushed below as if it were complete.
    pub fn flush(&mut self, track_id: TrackId) -> Result<Vec<Sample>> {
        let RtpStreamDepacketiser {
            tracks,
            loss_events,
            ..
        } = self;
        let Some((_, st)) = tracks.iter_mut().find(|(id, _)| *id == track_id) else {
            return Ok(Vec::new());
        };
        let rest = st.seq.source.finish();
        let taken = match rest.takeover {
            Some(takeover) => Self::take_over(st, loss_events, track_id, takeover),
            None => Ok(Vec::new()),
        };
        loss_events.discarded(track_id, rest.discarded);
        let mut out = Vec::new();

        let result = Self::resolve_holes(st, loss_events, track_id, &mut out);

        Self::end_open_unit(st, loss_events, track_id, &mut out, false);
        st.unusable.clear();
        let result = taken
            .as_ref()
            .map(|_| ())
            .map_err(Clone::clone)
            .and(result)
            .and(Self::deliver_decided(
                st,
                loss_events,
                track_id,
                &mut out,
                true,
            ))
            .and(Self::drain_pending(st, loss_events, track_id, &mut out));
        let mut samples = taken.unwrap_or_default();
        samples.extend(derive_dts(st, loss_events, track_id, out, true));
        Self::hand_out(st, samples, result)
    }

    fn drain_pending(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        if st.reordered && st.kind.is_video() {
            Self::resolve_window(st, loss_events, track_id, out, true)?;
        } else if st.kind.is_video() {
            let step = (st.last_duration != 0)
                .then_some(st.last_duration)
                .or(st.declared_duration);
            if let Some(step) = step {
                for p in st.pending.drain(..) {
                    let ts = to_ticks(p.unwrapped_ts);
                    out.push(Sample::new(
                        p.data,
                        Some(ts),
                        Some(ts),
                        Some(step),
                        p.is_sync,
                    )?);
                }
            } else if st.pending.len() > 1 {
                for p in st.pending.drain(..) {
                    let ts = to_ticks(p.unwrapped_ts);
                    out.push(Sample::new(p.data, Some(ts), Some(ts), Some(1), p.is_sync)?);
                }
            }
        } else if let Some(duration) = known_duration(st) {
            Self::release_spaced(st, duration, out)?;
        }
        Ok(())
    }

    /// Resolve the oldest AUs of a reordered video track's window.
    ///
    /// RTP carries presentation time only, so under B-frame reorder the step to
    /// the next AU *in wire order* is not a frame duration (it can be zero or
    /// negative). The duration of an AU is its step to the next presentation
    /// instant, which is the smallest later timestamp seen; an AU
    /// with no later timestamp takes the frame period (declared, else the
    /// smallest positive step seen). With neither, the AU stays in the window
    /// rather than being given an invented duration.
    ///
    /// The head AU is resolved as soon as its presentation successor is exactly
    /// one frame period away (nothing can sit between them), so the hold is the
    /// AU's real reorder distance and a stream without reorder holds nothing. A
    /// successor that is further away may still be in flight: the head waits
    /// for it, at most `MAX_REORDER_DEPTH` AUs. With no frame period known yet
    /// the learned `au_window` decides. `drain_all` (flush) resolves every AU
    /// the window can resolve.
    fn resolve_window(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
        drain_all: bool,
    ) -> Result<()> {
        while !st.pending.is_empty() {
            let head_ts = st.pending[0].unwrapped_ts;
            let successor = st
                .seen_pts
                .range(head_ts.saturating_add(1)..)
                .next()
                .map(|(&t, _)| t - head_ts);
            let period = st.declared_duration.map(u64::from).or_else(|| {
                st.min_positive_step
                    .and_then(|p| u64::try_from(p).ok())
                    .filter(|&p| p > 0)
            });
            let ready = drain_all
                || st.pending_bytes() > st.limits.max_au_bytes
                || match period {
                    Some(p) => {
                        successor.is_some_and(|gap| gap <= p)
                            || st.pending.len() > MAX_REORDER_DEPTH
                    }
                    None => st.pending.len() > st.au_window,
                };
            if !ready {
                break;
            }
            let duration = match successor
                .or(period)
                .and_then(|d| u32::try_from(d).ok())
                .filter(|&d| d > 0)
            {
                Some(duration) => duration,
                None if drain_all => 1,
                None => break,
            };
            let p = st.pending.remove(0);
            let ts = to_ticks(p.unwrapped_ts);
            st.last_duration = duration;
            if let Some(oldest) = st.pending.iter().map(|p| p.unwrapped_ts).min() {
                while st
                    .seen_pts
                    .first_key_value()
                    .is_some_and(|(&t, _)| t < oldest)
                {
                    st.seen_pts.pop_first();
                }
            }
            out.push(Sample::new(
                p.data,
                Some(ts),
                Some(ts),
                Some(duration),
                p.is_sync,
            )?);
        }
        while st.pending.len() > 1 && st.holds_too_much() {
            Self::drop_oldest(st, loss_events, track_id, 1);
        }
        Ok(())
    }

    /// Reassemble the buffered packets into AUs and deliver them, or hold them
    /// while one is in doubt. Returns how many were not dropped.
    fn drain_complete(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
    ) -> Result<usize> {
        let pkts = core::mem::take(&mut st.cur_pkts);
        st.cur_bytes = 0;
        let aus = match st.kind {
            RtpMediaKind::H264 | RtpMediaKind::H265 => {
                let reassembly = match st.kind {
                    RtpMediaKind::H265 => reassemble_video_h265(&pkts, st.head)?,
                    _ => reassemble_video(&pkts, st.head)?,
                };
                // A report that names its unit is about the unit as a whole:
                // dropped (none comes back) or delivered with an unproven start.
                for report in &reassembly.damage {
                    if report.location().media_time().is_none() {
                        loss_events.push_back(RtpLossEvent::DamagedAccessUnit { track_id });
                    }
                }
                reassembly.units
            }
            RtpMediaKind::Aac => reassemble_audio(&pkts)?,
        };
        let mut count = aus.len();
        for au in aus {
            let unit = ReceivedUnit {
                pictures: match st.kind {
                    RtpMediaKind::H264 => st.fields.pictures_of(&au.data),
                    _ => UnitPictures::None,
                },
                head: st.head,
                au,
            };
            st.fields.learn(unit.pictures, unit.head == UnitHead::Whole);
            if st.undecided.is_empty() && st.lacks_a_picture(&unit) == Some(true) {
                count -= 1;
                continue;
            }
            st.undecided.push_back(unit);
            Self::deliver_decided(st, loss_events, track_id, out, false)?;
        }
        Ok(count)
    }

    /// Deliver, in order, the units held until the source has shown whether one of
    /// them lost a field. `is_over`: it will not show more, so a unit still in
    /// doubt goes.
    fn deliver_decided(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        out: &mut Vec<Sample>,
        is_over: bool,
    ) -> Result<()> {
        while let Some(unit) = st.undecided.front() {
            let lacks_a_picture = match st.lacks_a_picture(unit) {
                None if is_over || st.undecided.len() > MAX_REORDER_DEPTH => true,
                None if st.undecided_bytes() > st.limits.max_au_bytes => true,
                None => break,
                Some(lacks_a_picture) => lacks_a_picture,
            };
            let Some(unit) = st.undecided.pop_front() else {
                break;
            };
            if lacks_a_picture {
                st.lost_a_unit = true;
                loss_events.push_back(RtpLossEvent::DroppedAccessUnit {
                    track_id,
                    pts: to_ticks(st.unwrap(unit.au.timestamp)),
                });
            } else {
                Self::deliver(st, loss_events, track_id, unit, out)?;
            }
        }
        Ok(())
    }

    /// Unwrap the unit's timestamp and emit the previously-pending AU with
    /// `duration` = the delta to it.
    fn deliver(
        st: &mut TrackState,
        loss_events: &mut LossLog,
        track_id: TrackId,
        unit: ReceivedUnit,
        out: &mut Vec<Sample>,
    ) -> Result<()> {
        let ReceivedUnit { mut au, head, .. } = unit;
        if st.kind.is_video() {
            if head == UnitHead::Unproven {
                au.is_sync = st.parameter_sets.can_start_at(&st.config, &au.data);
                loss_events.push_back(RtpLossEvent::UnprovenAccessUnitStart {
                    track_id,
                    pts: to_ticks(st.unwrap(au.timestamp)),
                });
            } else if au.is_sync && st.lost_a_unit {
                au.is_sync = st.parameter_sets.are_known_for(&st.config, &au.data);
            }
            st.parameter_sets.delivered(&st.config, &au.data);
        }
        if st.declared_duration.is_none()
            && let Some(config) = in_band_config(st, &au.data)
        {
            st.declared_duration = declared_au_duration(st.kind, &config, st.clock_rate);
        }
        let unwrapped = st.unwrap(au.timestamp);
        // The wire timestamp is the *presentation* time (RFC 6184 §5.1 /
        // RFC 3640 §3.3.1), and RTP carries no second timestamp from which
        // a decode instant could be recovered. So a step backward means
        // the stream's presentation order is not its wire (decode) order —
        // a B-frame reorder — and `dts == pts` would be an unstated
        // assumption rather than a fact: report it (the samples themselves
        // are intact). See `RtpLossEvent::NonMonotonicTimestamp`.
        if let Some(prev) = st.last_unwrapped
            && unwrapped < prev
        {
            loss_events.push_back(RtpLossEvent::NonMonotonicTimestamp {
                track_id,
                previous_pts: to_ticks(prev),
                pts: to_ticks(unwrapped),
            });
        }
        // Track the smallest positive step between consecutive wire
        // timestamps: the frame-period estimate used when a step goes
        // backward (see the duration fallback below).
        if let Some(prev) = st.last_unwrapped {
            let step = unwrapped as i64 - prev as i64;
            if step > 0 && st.min_positive_step.is_none_or(|p| step < p) {
                st.min_positive_step = Some(step);
            }
        }
        st.last_unwrapped = Some(unwrapped);
        if st.first_unwrapped.is_none() {
            st.first_unwrapped = Some(unwrapped);
            if let Some(anchor) = st.sr_anchor.as_mut()
                && !anchor.resolved
            {
                let wire = u32::try_from(anchor.rtp_ts).unwrap_or(0);
                if let Some(extended) = extend_near(unwrapped, wire) {
                    anchor.rtp_ts = extended;
                }
                anchor.resolved = true;
            }
        }
        if st.kind.is_video()
            && (st.reordered
                || st
                    .pending
                    .last()
                    .is_some_and(|p| unwrapped < p.unwrapped_ts))
        {
            if !st.reordered {
                let first = st.next_seq - st.pending.len() as u64;
                let held: Vec<u64> = st.pending.iter().map(|p| p.unwrapped_ts).collect();
                for (i, ts) in held.into_iter().enumerate() {
                    st.remember_pts(ts, first + i as u64);
                }
            }
            st.reordered = true;
            if let Some((_, &pred)) = st.seen_pts.range(..unwrapped).next_back() {
                let lag = usize::try_from(st.next_seq - pred).unwrap_or(usize::MAX);
                st.au_window = st.au_window.max(lag.min(MAX_REORDER_DEPTH));
            }
            let seq = st.next_seq;
            st.remember_pts(unwrapped, seq);
            st.next_seq += 1;
            st.pending.push(PendingAu {
                unwrapped_ts: unwrapped,
                is_sync: au.is_sync,
                data: au.data,
            });
            Self::resolve_window(st, loss_events, track_id, out, false)?;
            return Ok(());
        }
        if st.continues_group(unwrapped) {
            return Self::extend_group(st, loss_events, track_id, unwrapped, au, out);
        }
        let was_split = st.split_group.take().is_some();
        if st.kind.is_video() && !st.pending.is_empty() {
            let last_ts = st
                .pending
                .last()
                .map(|p| p.unwrapped_ts)
                .unwrap_or(unwrapped);
            let forward = unwrapped.saturating_sub(last_ts);
            let step = if forward > 0 {
                u32::try_from(forward).ok().filter(|&d| d > 0)
            } else {
                (st.last_duration != 0)
                    .then_some(st.last_duration)
                    .or(st.declared_duration)
            };
            if let Some(step) = step {
                if forward > 0 {
                    st.last_duration = step;
                }
                for p in st.pending.drain(..) {
                    let ts = to_ticks(p.unwrapped_ts);
                    out.push(Sample::new(
                        p.data,
                        Some(ts),
                        Some(ts),
                        Some(step),
                        p.is_sync,
                    )?);
                }
            } else {
                while st.holds_too_much() {
                    let p = st.pending.remove(0);
                    let ts = to_ticks(p.unwrapped_ts);
                    out.push(Sample::new(p.data, Some(ts), Some(ts), Some(1), p.is_sync)?);
                }
            }
        } else if !st.pending.is_empty() {
            let prev_ts = st.pending[0].unwrapped_ts;
            // Duration = the *forward* step to this AU's presentation
            // time. On a stream whose presentation order is its wire order
            // that is exactly the frame period. On a reordered one it is
            // the distance to the next presentation instant, which is not
            // a per-frame duration at all — and no online rule can do
            // better, because RTP carries no decode time and the frame
            // period is only recoverable once a consecutive presentation
            // pair has been seen (which a reorder pattern may not show for
            // a whole GOP). This is reported through
            // [`RtpLossEvent::NonMonotonicTimestamp`]; a consumer that
            // needs exact per-frame durations should take the batch
            // [`crate::rtp::RtpDepacketiser`] path, which sees the whole
            // stream and can derive the period exactly.
            let forward = unwrapped.saturating_sub(prev_ts);
            let count = st.pending.len() as u64;
            // A step backward (presentation reorder) or a repeated
            // timestamp has no forward delta; fall back to the smallest
            // positive step seen, then to the declared frame timing. The
            // running minimum can be negative on a hostile series, so it is
            // converted with a checked conversion, not an `as` cast.
            let delta = if forward > 0 {
                Some(forward)
            } else if was_split {
                None
            } else {
                st.min_positive_step
                    .and_then(|p| u64::try_from(p).ok())
                    .filter(|&p| p > 0)
                    .or_else(|| st.declared_duration.map(|d| u64::from(d) * count))
            };
            // Per-AU share of an aggregated group. When the group's delta
            // is smaller than its AU count the timestamps cannot resolve
            // the AUs (a share would be 0 ticks), so each AU takes the last
            // real per-AU duration or the declared one instead; with
            // neither the group has no truthful duration and is reported
            // as dropped.
            let share = delta.map(|d| d / count).filter(|&e| e > 0);
            match (delta, share) {
                (Some(delta), Some(each)) => {
                    for (index, p) in st.pending.drain(..).enumerate() {
                        let offset = each * index as u64;
                        let duration = if index as u64 + 1 == count {
                            delta - offset
                        } else {
                            each
                        };
                        let duration = u32::try_from(duration).unwrap_or(u32::MAX);
                        st.last_duration = duration;
                        let ts = to_ticks(p.unwrapped_ts.saturating_add(offset));
                        out.push(Sample::new(
                            p.data,
                            Some(ts),
                            Some(ts),
                            Some(duration),
                            p.is_sync,
                        )?);
                    }
                }
                _ => {
                    let per_au = (st.last_duration != 0)
                        .then_some(st.last_duration)
                        .or(st.declared_duration);
                    match per_au {
                        Some(each) => {
                            Self::release_spaced(st, each, out)?;
                        }
                        None => {
                            let count = st.pending.len();
                            Self::drop_oldest(st, loss_events, track_id, count);
                        }
                    }
                }
            }
        }
        st.pending.push(PendingAu {
            unwrapped_ts: unwrapped,
            is_sync: au.is_sync,
            data: au.data,
        });
        st.next_seq += 1;
        Ok(())
    }
}

/// [`Stage`] adoption (media plane step 2e) — with a real restriction, stated
/// plainly rather than papered over: `Stage::feed` carries no track key, but
/// every [`push`](Self::push)/[`flush`](Self::flush) call on this type
/// requires an explicit `track_id`, because `RtpStreamDepacketiser` is
/// inherently multi-track (the whole point of
/// [`sync_start_decode_times`](Self::sync_start_decode_times) is correlating
/// *several* tracks' RTCP Sender Reports against one shared wallclock — that
/// needs their state alive together in one instance, not one instance per
/// track). So this impl only works for a depacketiser constructed with
/// **exactly one** track: `feed`/`finish` target that track directly, and
/// return [`Error::InvalidInput`] otherwise. Multi-track depacketisation
/// keeps driving [`push`](Self::push)/[`flush`](Self::flush) with an explicit
/// `track_id` directly — that inherent API is unchanged and still the right
/// tool for that case.
impl Stage for RtpStreamDepacketiser {
    type In<'a> = &'a [u8];
    type Out = Sample;
    type Error = Error;

    fn feed(&mut self, input: &[u8], _now: Instant) -> Result<()> {
        let [(track_id, _)] = self.tracks.as_slice() else {
            return Err(Error::InvalidInput(
                "Stage::feed requires RtpStreamDepacketiser to be constructed with exactly one track",
            ));
        };
        let track_id = *track_id;
        let samples = self.push(track_id, input)?;
        self.stage_ready.extend(samples);
        Ok(())
    }

    fn poll(&mut self) -> Option<Sample> {
        self.stage_ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        let [(track_id, _)] = self.tracks.as_slice() else {
            return Err(Error::InvalidInput(
                "Stage::finish requires RtpStreamDepacketiser to be constructed with exactly one track",
            ));
        };
        let track_id = *track_id;
        let samples = self.flush(track_id)?;
        self.stage_ready.extend(samples);
        Ok(())
    }

    /// Honest against the one real bound this type enforces:
    /// `RtpStreamLimits::max_au_bytes`, the in-progress access-unit buffer a runaway
    /// (never-terminated) AU would otherwise grow without limit.
    fn demand(&self) -> Demand {
        let saturated = self
            .tracks
            .first()
            .map(|(_, st)| st.cur_bytes >= st.limits.max_au_bytes)
            .unwrap_or(false);
        if saturated {
            Demand::Saturated
        } else {
            Demand::default()
        }
    }
}

/// The sources every BYE in the compound packet `bytes` names (RFC 3550 §6.6).
fn rtcp_goodbyes(bytes: &[u8]) -> Vec<u32> {
    let mut sources = Vec::new();
    let mut off = 0usize;
    while let Some(rest) = bytes.get(off..).filter(|rest| !rest.is_empty()) {
        let Ok(packet) = rtp_packet::rtcp::RtcpPacket::parse(rest) else {
            break;
        };
        if let rtp_packet::rtcp::RtcpPacket::Bye(bye) = &packet {
            sources.extend_from_slice(&bye.sources);
        }
        match packet.serialized_len() {
            0 => break,
            len => off = off.saturating_add(len),
        }
    }
    sources
}

/// Whether `bytes` is one or more well-formed RTCP packets back to back: each
/// sub-packet parses and its own length stays inside the datagram.
fn rtcp_well_formed(bytes: &[u8]) -> bool {
    let mut off = 0usize;
    if bytes.is_empty() {
        return false;
    }
    while off < bytes.len() {
        let Ok(packet) = rtp_packet::rtcp::RtcpPacket::parse(&bytes[off..]) else {
            return false;
        };
        let len = packet.serialized_len();
        if len == 0 {
            return false;
        }
        let Some(next) = off.checked_add(len) else {
            return false;
        };
        if next > bytes.len() {
            return false;
        }
        off = next;
    }
    true
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_timestamp_exactly_half_the_clock_ahead_unwraps_forward() {
        let half = 1u32 << 31;
        assert_eq!(
            unwrap_ts(Some(5), 5u32.wrapping_add(half)),
            5 + u64::from(half)
        );
        assert_eq!(
            unwrap_ts(Some(5 + u64::from(half)), 5),
            5 + (1u64 << 32),
            "half the clock behind the extended value is the next lap"
        );
    }
    use super::*;
    use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
    use test_harness::values::timescale;

    fn dummy_avc() -> CodecConfig {
        CodecConfig::Avc {
            config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 0x42,
                profile_compatibility: 0,
                level_indication: 0x1E,
                length_size_minus_one: 3,
                sps: alloc::vec![],
                pps: alloc::vec![],
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: alloc::vec![],
            }),
            width: 0,
            height: 0,
        }
    }

    const SPS_25FPS_FIXED: &[u8] = &[
        0x67, 0x64, 0x00, 0x0D, 0xAC, 0xD9, 0x41, 0x41, 0xFB, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00,
        0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x42, 0x99, 0x60,
    ];
    const SPS_NO_TIMING: &[u8] = &[
        0x67, 0x64, 0x00, 0x0D, 0xAD, 0xC8, 0xBF, 0xFE, 0x03, 0xC1, 0x41, 0xF9,
    ];
    const ASC_LC_48K_STEREO_1024: [u8; 2] = [0x11, 0x90];
    const ASC_LC_48K_STEREO_960: [u8; 2] = [0x11, 0x94];

    fn avc_with_sps(sps: &[u8]) -> CodecConfig {
        let CodecConfig::Avc {
            mut config,
            width,
            height,
        } = dummy_avc()
        else {
            unreachable!()
        };
        config.config.sps = alloc::vec![isobmff::nalu_types::AvcSps::new(sps.to_vec())];
        CodecConfig::Avc {
            config,
            width,
            height,
        }
    }

    fn declare_reorder_depth(d: &mut RtpStreamDepacketiser, depth: usize) {
        for (_, st) in &mut d.tracks {
            st.dts = DtsDeriver::new(Some(depth));
        }
    }

    fn single_track(
        kind: RtpMediaKind,
        config: CodecConfig,
        clock: Timescale,
    ) -> RtpStreamDepacketiser {
        RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(TrackId::new(1), kind, config, clock,)],
            crate::rtp_stream::test_rtp_limits(),
        )
    }

    #[test]
    fn test_sps_fixtures_declare_what_the_tests_assume() {
        let t = broadcast_bitstream::sps::decode_avc_vui_timing(SPS_25FPS_FIXED)
            .unwrap()
            .unwrap();
        assert!(t.num_units_in_tick() == 1 && t.time_scale() == 50);
        assert!(
            broadcast_bitstream::sps::decode_avc_vui_timing(SPS_NO_TIMING)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn flush_after_first_h264_au_uses_sps_vui_frame_period() {
        let id = TrackId::new(1);
        let mut d = single_track(
            RtpMediaKind::H264,
            avc_with_sps(SPS_25FPS_FIXED),
            timescale(90_000),
        );
        assert!(
            d.push(id, &vpkt(1, 1000, true, &[0x65, 0xAA]))
                .unwrap()
                .is_empty()
        );
        let out = d.flush(id).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].timing.and_then(|t| t.duration()), Some(90_000 / 25));
    }

    #[test]
    fn set_track_config_refreshes_the_declared_duration() {
        let id = TrackId::new(1);
        let mut d = single_track(
            RtpMediaKind::H264,
            avc_with_sps(SPS_NO_TIMING),
            timescale(90_000),
        );
        d.set_track_config(id, avc_with_sps(SPS_25FPS_FIXED));
        assert!(
            d.push(id, &vpkt(1, 1000, true, &[0x65, 0xAA]))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            d.flush(id).unwrap()[0].timing.and_then(|t| t.duration()),
            Some(3600)
        );
    }

    #[test]
    fn flush_without_any_known_duration_holds_instead_of_inventing_one() {
        let id = TrackId::new(1);
        let mut d = single_track(
            RtpMediaKind::H264,
            avc_with_sps(SPS_NO_TIMING),
            timescale(90_000),
        );
        assert!(
            d.push(id, &vpkt(1, 1000, true, &[0x65, 0xAA]))
                .unwrap()
                .is_empty()
        );
        assert!(d.flush(id).unwrap().is_empty());
        let out = d.push(id, &vpkt(2, 4000, true, &[0x41, 0xBB])).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].timing.and_then(|t| t.duration()), Some(3000));
    }

    #[test]
    fn flush_after_first_aac_au_uses_asc_frame_length() {
        let id = TrackId::new(1);
        for (asc, expected) in [(ASC_LC_48K_STEREO_1024, 1024), (ASC_LC_48K_STEREO_960, 960)] {
            let cfg = crate::rtp_sdp::aac_config_from_asc_bytes(asc.to_vec()).unwrap();
            let mut d = single_track(RtpMediaKind::Aac, cfg, timescale(48_000));
            assert!(
                d.push(id, &aac_packet(1, 5000, &[&[1, 2]]))
                    .unwrap()
                    .is_empty()
            );
            let out = d.flush(id).unwrap();
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].timing.and_then(|t| t.duration()), Some(expected));
        }
    }

    #[test]
    fn aggregated_group_with_delta_below_au_count_uses_declared_au_duration() {
        let id = TrackId::new(1);
        let cfg =
            crate::rtp_sdp::aac_config_from_asc_bytes(ASC_LC_48K_STEREO_1024.to_vec()).unwrap();
        let mut d = single_track(RtpMediaKind::Aac, cfg, timescale(48_000));
        let aus: [&[u8]; 4] = [&[1], &[2], &[3], &[4]];
        assert!(d.push(id, &aac_packet(1, 10_000, &aus)).unwrap().is_empty());
        assert!(
            d.push(id, &aac_packet(2, 10_002, &[&[5]]))
                .unwrap()
                .is_empty()
        );
        let out = d.push(id, &aac_packet(3, 12_000, &[&[6]])).unwrap();
        let got: Vec<_> = out
            .iter()
            .map(|s| {
                (
                    s.timing.and_then(|t| t.pts()),
                    s.timing.and_then(|t| t.duration()),
                )
            })
            .collect();
        assert_eq!(
            got,
            alloc::vec![
                (Some(10_000), Some(1024)),
                (Some(11_024), Some(1024)),
                (Some(12_048), Some(1024)),
                (Some(13_072), Some(1024)),
            ]
        );
    }

    #[test]
    fn aggregated_group_with_delta_below_au_count_and_no_known_duration_is_not_emitted() {
        let id = TrackId::new(1);
        let mut d = single_track(RtpMediaKind::Aac, dummy_avc(), timescale(48_000));
        let aus: [&[u8]; 4] = [&[1], &[2], &[3], &[4]];
        assert!(d.push(id, &aac_packet(1, 10_000, &aus)).unwrap().is_empty());
        assert!(
            d.push(id, &aac_packet(2, 10_002, &[&[5]]))
                .unwrap()
                .is_empty()
        );
        let out = d.push(id, &aac_packet(3, 12_000, &[&[6]])).unwrap();
        assert!(out.is_empty());
    }

    fn aac_packet(seq: u16, ts: u32, aus: &[&[u8]]) -> Vec<u8> {
        let mut p = alloc::vec![0x80u8, 96];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&[0, 0, 0, 0]);
        let headers_bits = (aus.len() * 16) as u16;
        p.extend_from_slice(&headers_bits.to_be_bytes());
        for au in aus {
            p.extend_from_slice(&((au.len() as u16) << 3).to_be_bytes());
        }
        for au in aus {
            p.extend_from_slice(au);
        }
        p
    }

    #[test]
    fn aggregated_aac_packet_spreads_its_timestamp_over_its_aus() {
        let id = TrackId::new(2);
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                id,
                RtpMediaKind::Aac,
                dummy_avc(),
                timescale(48_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        let aus: [&[u8]; 4] = [&[1, 1], &[2, 2], &[3, 3], &[4, 4]];
        assert!(d.push(id, &aac_packet(1, 10_000, &aus)).unwrap().is_empty());
        assert!(
            d.push(id, &aac_packet(2, 14_096, &[&[5, 5]]))
                .unwrap()
                .is_empty()
        );
        let out = d.push(id, &aac_packet(3, 15_120, &[&[6, 6]])).unwrap();
        let got: Vec<_> = out
            .iter()
            .map(|s| {
                (
                    s.timing.and_then(|t| t.pts()),
                    s.timing.and_then(|t| t.duration()),
                )
            })
            .collect();
        assert_eq!(
            got,
            alloc::vec![
                (Some(10_000), Some(1024)),
                (Some(11_024), Some(1024)),
                (Some(12_048), Some(1024)),
                (Some(13_072), Some(1024)),
            ]
        );
    }

    fn vpkt(seq: u16, ts: u32, marker: bool, nal: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&[0, 0, 0, 0]);
        p.extend_from_slice(nal);
        p
    }

    #[test]
    fn video_stream_recovers_durations_and_sync() {
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        declare_reorder_depth(&mut d, 0);

        // AU0 @1000 (IDR), AU1 @4000 (non-IDR), AU2 @7000 (non-IDR). 3000-tick spacing.
        let idr = [0x65u8, 0xAA];
        let non = [0x41u8, 0xBB];
        // AU0: emits nothing yet (duration needs AU1).
        assert!(
            d.push(TrackId::new(1), &vpkt(1, 1000, true, &idr))
                .unwrap()
                .is_empty()
        );
        // AU1 arrives → AU0 emitted with duration 3000, is_sync=true.
        let s0 = d.push(TrackId::new(1), &vpkt(2, 4000, true, &non)).unwrap();
        assert_eq!(s0.len(), 1);
        assert_eq!(s0[0].timing.and_then(|t| t.duration()), Some(3000));
        assert!(s0[0].flags.is_sync);
        assert_eq!(s0[0].composition_offset().expect("offset").unwrap_or(0), 0);
        // AU2 arrives → AU1 emitted, duration 3000, is_sync=false.
        let s1 = d.push(TrackId::new(1), &vpkt(3, 7000, true, &non)).unwrap();
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].timing.and_then(|t| t.duration()), Some(3000));
        assert!(!s1[0].flags.is_sync);
        // flush → AU2 emitted with the last-known duration (3000).
        let s2 = d.flush(TrackId::new(1)).unwrap();
        assert_eq!(s2.len(), 1);
        assert_eq!(s2[0].timing.and_then(|t| t.duration()), Some(3000));
    }

    /// [`Stage::feed`]/[`Stage::poll`]/[`Stage::finish`] on a single-track
    /// depacketiser must reproduce exactly what
    /// [`RtpStreamDepacketiser::push`]/[`RtpStreamDepacketiser::flush`]
    /// already return — the trait impl is a delegation, not a second
    /// implementation that could drift from the first.
    #[test]
    fn stage_feed_poll_finish_matches_push_flush() {
        let idr = [0x65u8, 0xAA];
        let non = [0x41u8, 0xBB];
        let packets = [
            vpkt(1, 1000, true, &idr),
            vpkt(2, 4000, true, &non),
            vpkt(3, 7000, true, &non),
        ];

        // Oracle: drive the inherent push/flush API directly.
        let mut oracle = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        let mut oracle_samples: Vec<Sample> = Vec::new();
        for pkt in &packets {
            oracle_samples.extend(oracle.push(TrackId::new(1), pkt).unwrap());
        }
        oracle_samples.extend(oracle.flush(TrackId::new(1)).unwrap());

        // Same input, driven through Stage instead.
        let mut staged = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        let mut staged_samples: Vec<Sample> = Vec::new();
        for pkt in &packets {
            Stage::feed(&mut staged, pkt, Instant::ZERO).unwrap();
            while let Some(s) = Stage::poll(&mut staged) {
                staged_samples.push(s);
            }
        }
        Stage::finish(&mut staged).unwrap();
        while let Some(s) = Stage::poll(&mut staged) {
            staged_samples.push(s);
        }

        assert_eq!(staged_samples.len(), oracle_samples.len());
        for (s, o) in staged_samples.iter().zip(oracle_samples.iter()) {
            assert_eq!(
                s.timing.and_then(|t| t.dts()),
                o.timing.and_then(|t| t.dts())
            );
            assert_eq!(
                s.timing.and_then(|t| t.pts()),
                o.timing.and_then(|t| t.pts())
            );
            assert_eq!(
                s.timing.and_then(|t| t.duration()),
                o.timing.and_then(|t| t.duration())
            );
            assert_eq!(s.flags.is_sync, o.flags.is_sync);
            assert_eq!(s.data, o.data);
        }
    }

    /// `Stage::feed`/`Stage::finish` on a depacketiser constructed with more
    /// than one track must error cleanly (no track key to target), not
    /// silently pick one — see the `Stage` impl's own doc comment.
    #[test]
    fn stage_feed_errors_on_multi_track_construction() {
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![
                RtpStreamTrack::new(
                    TrackId::new(1),
                    RtpMediaKind::H264,
                    dummy_avc(),
                    timescale(90_000)
                ),
                RtpStreamTrack::new(
                    TrackId::new(2),
                    RtpMediaKind::H264,
                    dummy_avc(),
                    timescale(90_000)
                ),
            ],
            crate::rtp_stream::test_rtp_limits(),
        );
        let err = Stage::feed(&mut d, &vpkt(1, 1000, true, &[0x65]), Instant::ZERO).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
        let err2 = Stage::finish(&mut d).unwrap_err();
        assert!(matches!(err2, Error::InvalidInput(_)));
    }

    /// Builds one FU-A (RFC 6184 §5.8) fragment payload: `fu_indicator` +
    /// `fu_header` (start bit only on the first fragment, end bit **never**
    /// set) + `extra_len` bytes of filler — the "dropped final fragment"
    /// scenario audit-ingest #4 flags.
    fn fu_a_fragment(start: bool, extra_len: usize) -> Vec<u8> {
        const NAL_TYPE_FU_A: u8 = 28;
        const FU_START: u8 = 0x80;
        const ORIG_TYPE_IDR: u8 = 5;
        let fu_header = if start {
            FU_START | ORIG_TYPE_IDR
        } else {
            ORIG_TYPE_IDR
        };
        let mut payload = alloc::vec![NAL_TYPE_FU_A, fu_header];
        payload.extend(core::iter::repeat_n(0xABu8, extra_len));
        payload
    }

    /// A never-terminating FU-A run (end bit never set, marker bit never
    /// set, same RTP timestamp throughout — exactly a dropped/corrupted
    /// final fragment or a hostile encoder) must not grow `cur_pkts`
    /// without bound: [`RtpStreamLimits::max_au_bytes`] must trip, dropping the
    /// partial AU, and the depacketiser must keep working normally
    /// afterward (resync proof) rather than being wedged or OOMing.
    /// The access-unit cap is the caller's: a 16 KiB `max_au_bytes` trips
    /// within nine 2 KiB fragments (#4378).
    #[test]
    fn the_access_unit_cap_is_the_callers() {
        const FILLER: usize = 2048;
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_au_bytes(16 << 10)
                .with_max_reorder_window(256)
                .with_reorder_depth(0)
                .with_max_loss_events(NonZeroUsize::MAX)
                .with_max_track_wall_skew(core::time::Duration::from_secs(3600)),
        );
        let tripped = (0..9u16).position(|i| {
            d.push(
                TrackId::new(1),
                &vpkt(i, 1000, false, &fu_a_fragment(i == 0, FILLER)),
            )
            .is_err()
        });
        assert_eq!(tripped, Some(7), "the eighth fragment passes 16 KiB");
    }

    /// #5208: the start-of-run probe held eight units whatever their size.
    #[test]
    fn the_start_of_run_probe_counts_against_the_access_unit_cap() {
        const PICTURE: usize = 1000;
        const CAP: usize = 2500;
        const PICTURES: u16 = 12;
        const TICKS: u32 = 3600;
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits().with_max_au_bytes(CAP),
        );
        let mut nal = alloc::vec![0x65u8];
        nal.extend(core::iter::repeat_n(0xAB, PICTURE));
        let mut first_sample_after = None;
        let mut samples = 0usize;
        for i in 0..PICTURES {
            let out = d
                .push(TrackId::new(1), &vpkt(i, u32::from(i) * TICKS, true, &nal))
                .expect("push");
            samples += out.len();
            if samples > 0 && first_sample_after.is_none() {
                first_sample_after = Some(i);
            }
        }
        let first = first_sample_after.expect("samples leave the probe");
        assert!(first < 4, "first sample left after picture {first}");
    }

    #[test]
    fn runaway_fu_a_without_end_bit_is_bounded_not_unbounded() {
        let mut d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(1),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        declare_reorder_depth(&mut d, 0);

        // Each fragment carries ~2 KiB of filler; MAX_AU_BUFFER_BYTES (4 MiB)
        // must trip well before we'd reach an unreasonable iteration count —
        // bounding proves the cap, not exhausting real memory.
        const FRAGMENT_FILLER: usize = 2048;
        let mut hit_cap = false;
        let mut resume_seq: u16 = 0;
        for i in 0..4096u16 {
            match d.push(
                TrackId::new(1),
                &vpkt(i, 1000, false, &fu_a_fragment(i == 0, FRAGMENT_FILLER)),
            ) {
                Ok(samples) => assert!(
                    samples.is_empty(),
                    "a never-completing AU must not emit a sample"
                ),
                Err(e) => {
                    assert!(
                        matches!(e, crate::error::Error::BufferCapExceeded { .. }),
                        "unexpected error variant: {e:?}"
                    );
                    hit_cap = true;
                    // The sequence gate (issue #779) already accepted packet
                    // `i` as in-order before `push_one` hit the byte cap, so
                    // `i + 1` is the real next-expected sequence number —
                    // resuming from a low/reused one (as this test did
                    // pre-#779, back when sequence numbers were ignored)
                    // would now look like a very late duplicate and be
                    // discarded, not a fresh start.
                    resume_seq = i.wrapping_add(1);
                    break;
                }
            }
        }
        assert!(
            hit_cap,
            "expected MAX_AU_BUFFER_BYTES to trip well within {} fragments \
             (never grow unbounded)",
            4096
        );

        // Resync proof: normal AUs at fresh timestamps process exactly as if
        // nothing had gone wrong — the overflow reset internal state cleanly.
        let idr = [0x65u8, 0xAA];
        let non = [0x41u8, 0xBB];
        assert!(
            d.push(TrackId::new(1), &vpkt(resume_seq, 4000, true, &idr))
                .unwrap()
                .is_empty()
        );
        let s = d
            .push(
                TrackId::new(1),
                &vpkt(resume_seq.wrapping_add(1), 7000, true, &non),
            )
            .unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].timing.and_then(|t| t.duration()), Some(3000));
        assert!(s[0].flags.is_sync);
        assert!(
            d.poll_loss_event().is_none(),
            "no loss event expected: the byte-cap overflow is its own \
             recorded corrective action, and the sequence numbers this \
             resync uses are contiguous with the ones already accepted"
        );
    }

    #[test]
    fn track_specs_use_clock_rate_as_timescale() {
        let d = RtpStreamDepacketiser::new(
            alloc::vec![RtpStreamTrack::new(
                TrackId::new(7),
                RtpMediaKind::H264,
                dummy_avc(),
                timescale(90_000),
            )],
            crate::rtp_stream::test_rtp_limits(),
        );
        let specs = d.track_specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].track_id, TrackId::new(7));
        assert_eq!(specs[0].timescale.get(), 90_000);
    }
    fn max_hold_in_aus(
        presentation_order_of_wire: &[u32],
        depth: usize,
    ) -> (usize, Vec<(u64, u32)>) {
        let id = TrackId::new(1);
        let mut d = single_track(
            RtpMediaKind::H264,
            avc_with_sps(SPS_25FPS_FIXED),
            timescale(90_000),
        );
        declare_reorder_depth(&mut d, depth);
        let mut emitted = Vec::new();
        let mut max_hold = 0;
        for (n, &frame) in presentation_order_of_wire.iter().enumerate() {
            let nal: &[u8] = if n == 0 { &[0x65, 0xAA] } else { &[0x41, 0xBB] };
            let ts = 1000 + frame * 3600;
            for s in d.push(id, &vpkt(n as u16, ts, true, nal)).unwrap() {
                emitted.push((
                    s.timing.and_then(|t| t.pts()).unwrap() as u64,
                    s.timing.and_then(|t| t.duration()).unwrap(),
                ));
            }
            max_hold = max_hold.max(n + 1 - emitted.len());
        }
        (max_hold, emitted)
    }

    #[test]
    fn reorder_window_tracks_the_observed_depth_not_a_fixed_size() {
        // The bounds are the duration window plus, once at the start of the
        // run, the `depth` samples the DTS derivation holds for its anchor.
        let one_b: Vec<u32> = [0, 2, 1, 4, 3, 6, 5, 8, 7, 10, 9, 12, 11, 14, 13].to_vec();
        let (hold, emitted) = max_hold_in_aus(&one_b, 1);
        assert!(hold <= 3 + 1, "one B frame held {hold} AUs");
        assert!(emitted.iter().skip(3).all(|&(_, dur)| dur == 3600));

        let two_b: Vec<u32> = [
            0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 12, 10, 11, 15, 13, 14, 18, 16, 17,
        ]
        .to_vec();
        let (hold, emitted) = max_hold_in_aus(&two_b, 2);
        assert!(hold <= 4 + 2, "two B frames held {hold} AUs");
        assert!(emitted.iter().skip(4).all(|&(_, dur)| dur == 3600));

        let none: Vec<u32> = (0..12).collect();
        assert_eq!(max_hold_in_aus(&none, 0).0, 1);
    }

    /// A wire timestamp that falls by one tick per AU for the whole session
    /// kept every AU's presentation time; the memory is now the
    /// reorder window plus [`MAX_REORDER_DEPTH`] (#4344).
    #[test]
    fn remembered_presentation_times_stay_within_the_window() {
        const AUS: u32 = 200_000;
        let id = TrackId::new(1);
        let mut d = single_track(
            RtpMediaKind::H264,
            avc_with_sps(SPS_25FPS_FIXED),
            timescale(90_000),
        );
        let start = 1_000_000u32;
        for n in 0..AUS {
            let nal: &[u8] = if n == 0 { &[0x65, 0xAA] } else { &[0x41, 0xBB] };
            let _ = d.push(id, &vpkt(n as u16, start - n, true, nal));
        }
        let st = d.tracks.iter().map(|(_, st)| st).next().unwrap();
        assert!(st.reordered, "the falling series took the reorder path");
        assert!(
            st.seen_pts.len() <= st.limits.max_reorder_window + MAX_REORDER_DEPTH,
            "{} presentation times remembered",
            st.seen_pts.len()
        );
    }

    #[test]
    fn reorder_window_is_capped() {
        let mut wire = alloc::vec![0u32];
        for k in (1..40u32).rev() {
            wire.push(k);
        }
        let (hold, _) = max_hold_in_aus(&wire, 0);
        assert!(hold <= MAX_REORDER_DEPTH + 1, "held {hold}");
    }
}
/// Every profile: the shared 4K-safe per-unit access unit ceiling (#4809).
const RTP_STREAM_MAX_AU_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 64 access units awaiting presentation order. Provisional until measured (#4834): an RTP stream would exercise it.
const RTP_STREAM_MAX_REORDER_WINDOW_EMBEDDED: usize = 64;
/// Device: 256 access units, the depacketiser's former value.
const RTP_STREAM_MAX_REORDER_WINDOW_DEVICE: usize = 256;
/// Server: 256 access units, the origin's value.
const RTP_STREAM_MAX_REORDER_WINDOW_SERVER: usize = 256;
/// Headend: 256 access units.
const RTP_STREAM_MAX_REORDER_WINDOW_HEADEND: usize = 256;
/// Embedded: 8 packets of sequence reorder. Provisional until measured (#4834): an RTP stream would exercise it.
const RTP_STREAM_REORDER_DEPTH_EMBEDDED: usize = 8;
/// Device: 16 packets, the depacketiser's former value.
const RTP_STREAM_REORDER_DEPTH_DEVICE: usize = 16;
/// Server: 16 packets, the origin's value.
const RTP_STREAM_REORDER_DEPTH_SERVER: usize = 16;
/// Headend: 16 packets.
const RTP_STREAM_REORDER_DEPTH_HEADEND: usize = 16;
/// Embedded: 16 pending loss signals between drains. Provisional until measured (#4834): an RTP stream would exercise it.
const RTP_STREAM_MAX_LOSS_EVENTS_EMBEDDED: core::num::NonZeroUsize = crate::units::non_zero(16);
/// Device: 64 pending loss signals between drains.
const RTP_STREAM_MAX_LOSS_EVENTS_DEVICE: core::num::NonZeroUsize = crate::units::non_zero(64);
/// Server: 64 pending loss signals, the origin's WHIP value.
const RTP_STREAM_MAX_LOSS_EVENTS_SERVER: core::num::NonZeroUsize = crate::units::non_zero(64);
/// Headend: 256 pending loss signals across many sessions' bursts.
const RTP_STREAM_MAX_LOSS_EVENTS_HEADEND: core::num::NonZeroUsize = crate::units::non_zero(256);
/// Every profile reads tracks within one hour of each other as one sender's offset, the origin's value.
const RTP_STREAM_MAX_TRACK_WALL_SKEW: core::time::Duration = core::time::Duration::from_secs(3600);

impl RtpStreamLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_au_bytes: RTP_STREAM_MAX_AU_BYTES,
            max_reorder_window: profile.select(
                RTP_STREAM_MAX_REORDER_WINDOW_EMBEDDED,
                RTP_STREAM_MAX_REORDER_WINDOW_DEVICE,
                RTP_STREAM_MAX_REORDER_WINDOW_SERVER,
                RTP_STREAM_MAX_REORDER_WINDOW_HEADEND,
            ),
            reorder_depth: profile.select(
                RTP_STREAM_REORDER_DEPTH_EMBEDDED,
                RTP_STREAM_REORDER_DEPTH_DEVICE,
                RTP_STREAM_REORDER_DEPTH_SERVER,
                RTP_STREAM_REORDER_DEPTH_HEADEND,
            ),
            max_loss_events: profile.select(
                RTP_STREAM_MAX_LOSS_EVENTS_EMBEDDED,
                RTP_STREAM_MAX_LOSS_EVENTS_DEVICE,
                RTP_STREAM_MAX_LOSS_EVENTS_SERVER,
                RTP_STREAM_MAX_LOSS_EVENTS_HEADEND,
            ),
            max_track_wall_skew: RTP_STREAM_MAX_TRACK_WALL_SKEW,
            source: SourceLimits::for_profile(profile),
        }
    }

    /// Replace [`Self::max_au_bytes`].
    #[must_use]
    pub const fn with_max_au_bytes(mut self, max_au_bytes: usize) -> Self {
        self.max_au_bytes = max_au_bytes;
        self
    }

    /// Replace [`Self::max_reorder_window`].
    #[must_use]
    pub const fn with_max_reorder_window(mut self, max_reorder_window: usize) -> Self {
        self.max_reorder_window = max_reorder_window;
        self
    }

    /// Replace [`Self::reorder_depth`].
    #[must_use]
    pub const fn with_reorder_depth(mut self, reorder_depth: usize) -> Self {
        self.reorder_depth = reorder_depth;
        self
    }

    /// Replace [`Self::max_loss_events`].
    #[must_use]
    pub const fn with_max_loss_events(mut self, max_loss_events: core::num::NonZeroUsize) -> Self {
        self.max_loss_events = max_loss_events;
        self
    }

    /// Replace [`Self::source`].
    #[must_use]
    pub const fn with_source(mut self, source: SourceLimits) -> Self {
        self.source = source;
        self
    }

    /// Replace [`Self::max_track_wall_skew`].
    #[must_use]
    pub const fn with_max_track_wall_skew(
        mut self,
        max_track_wall_skew: core::time::Duration,
    ) -> Self {
        self.max_track_wall_skew = max_track_wall_skew;
        self
    }
}

#[cfg(test)]
mod rtp_stream_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = RtpStreamLimits::for_profile(Profile::Embedded);
            assert_eq!(limits.max_au_bytes, RTP_STREAM_MAX_AU_BYTES, "max_au_bytes");
            assert_eq!(
                limits.max_reorder_window, RTP_STREAM_MAX_REORDER_WINDOW_EMBEDDED,
                "max_reorder_window"
            );
            assert_eq!(
                limits.reorder_depth, RTP_STREAM_REORDER_DEPTH_EMBEDDED,
                "reorder_depth"
            );
            assert_eq!(
                limits.max_loss_events, RTP_STREAM_MAX_LOSS_EVENTS_EMBEDDED,
                "max_loss_events"
            );
            assert_eq!(
                limits.max_track_wall_skew, RTP_STREAM_MAX_TRACK_WALL_SKEW,
                "max_track_wall_skew"
            );
        }
        {
            let limits = RtpStreamLimits::for_profile(Profile::Device);
            assert_eq!(limits.max_au_bytes, RTP_STREAM_MAX_AU_BYTES, "max_au_bytes");
            assert_eq!(
                limits.max_reorder_window, RTP_STREAM_MAX_REORDER_WINDOW_DEVICE,
                "max_reorder_window"
            );
            assert_eq!(
                limits.reorder_depth, RTP_STREAM_REORDER_DEPTH_DEVICE,
                "reorder_depth"
            );
            assert_eq!(
                limits.max_loss_events, RTP_STREAM_MAX_LOSS_EVENTS_DEVICE,
                "max_loss_events"
            );
            assert_eq!(
                limits.max_track_wall_skew, RTP_STREAM_MAX_TRACK_WALL_SKEW,
                "max_track_wall_skew"
            );
        }
        {
            let limits = RtpStreamLimits::for_profile(Profile::Server);
            assert_eq!(limits.max_au_bytes, RTP_STREAM_MAX_AU_BYTES, "max_au_bytes");
            assert_eq!(
                limits.max_reorder_window, RTP_STREAM_MAX_REORDER_WINDOW_SERVER,
                "max_reorder_window"
            );
            assert_eq!(
                limits.reorder_depth, RTP_STREAM_REORDER_DEPTH_SERVER,
                "reorder_depth"
            );
            assert_eq!(
                limits.max_loss_events, RTP_STREAM_MAX_LOSS_EVENTS_SERVER,
                "max_loss_events"
            );
            assert_eq!(
                limits.max_track_wall_skew, RTP_STREAM_MAX_TRACK_WALL_SKEW,
                "max_track_wall_skew"
            );
        }
        {
            let limits = RtpStreamLimits::for_profile(Profile::Headend);
            assert_eq!(limits.max_au_bytes, RTP_STREAM_MAX_AU_BYTES, "max_au_bytes");
            assert_eq!(
                limits.max_reorder_window, RTP_STREAM_MAX_REORDER_WINDOW_HEADEND,
                "max_reorder_window"
            );
            assert_eq!(
                limits.reorder_depth, RTP_STREAM_REORDER_DEPTH_HEADEND,
                "reorder_depth"
            );
            assert_eq!(
                limits.max_loss_events, RTP_STREAM_MAX_LOSS_EVENTS_HEADEND,
                "max_loss_events"
            );
            assert_eq!(
                limits.max_track_wall_skew, RTP_STREAM_MAX_TRACK_WALL_SKEW,
                "max_track_wall_skew"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| RtpStreamLimits::for_profile(p).max_au_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_au_bytes: {v:?}");
        let v = Profile::ALL.map(|p| RtpStreamLimits::for_profile(p).max_reorder_window);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_reorder_window: {v:?}"
        );
        let v = Profile::ALL.map(|p| RtpStreamLimits::for_profile(p).reorder_depth);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "reorder_depth: {v:?}");
        let v = Profile::ALL.map(|p| RtpStreamLimits::for_profile(p).max_loss_events);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_loss_events: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = RtpStreamLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_au_bytes(value);
            assert_eq!(changed.max_au_bytes, value);
            assert_eq!(
                changed.max_reorder_window, base.max_reorder_window,
                "max_reorder_window"
            );
            assert_eq!(changed.reorder_depth, base.reorder_depth, "reorder_depth");
            assert_eq!(
                changed.max_loss_events, base.max_loss_events,
                "max_loss_events"
            );
            assert_eq!(
                changed.max_track_wall_skew, base.max_track_wall_skew,
                "max_track_wall_skew"
            );
        }
        {
            let base = RtpStreamLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_reorder_window(value);
            assert_eq!(changed.max_reorder_window, value);
            assert_eq!(changed.max_au_bytes, base.max_au_bytes, "max_au_bytes");
            assert_eq!(changed.reorder_depth, base.reorder_depth, "reorder_depth");
            assert_eq!(
                changed.max_loss_events, base.max_loss_events,
                "max_loss_events"
            );
            assert_eq!(
                changed.max_track_wall_skew, base.max_track_wall_skew,
                "max_track_wall_skew"
            );
        }
        {
            let base = RtpStreamLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_reorder_depth(value);
            assert_eq!(changed.reorder_depth, value);
            assert_eq!(changed.max_au_bytes, base.max_au_bytes, "max_au_bytes");
            assert_eq!(
                changed.max_reorder_window, base.max_reorder_window,
                "max_reorder_window"
            );
            assert_eq!(
                changed.max_loss_events, base.max_loss_events,
                "max_loss_events"
            );
            assert_eq!(
                changed.max_track_wall_skew, base.max_track_wall_skew,
                "max_track_wall_skew"
            );
        }
        {
            let base = RtpStreamLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_loss_events(value);
            assert_eq!(changed.max_loss_events, value);
            assert_eq!(changed.max_au_bytes, base.max_au_bytes, "max_au_bytes");
            assert_eq!(
                changed.max_reorder_window, base.max_reorder_window,
                "max_reorder_window"
            );
            assert_eq!(changed.reorder_depth, base.reorder_depth, "reorder_depth");
            assert_eq!(
                changed.max_track_wall_skew, base.max_track_wall_skew,
                "max_track_wall_skew"
            );
        }
        {
            let base = RtpStreamLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_secs(1);
            let changed = base.with_max_track_wall_skew(value);
            assert_eq!(changed.max_track_wall_skew, value);
            assert_eq!(changed.max_au_bytes, base.max_au_bytes, "max_au_bytes");
            assert_eq!(
                changed.max_reorder_window, base.max_reorder_window,
                "max_reorder_window"
            );
            assert_eq!(changed.reorder_depth, base.reorder_depth, "reorder_depth");
            assert_eq!(
                changed.max_loss_events, base.max_loss_events,
                "max_loss_events"
            );
        }
    }
}
