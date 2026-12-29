//! The small fixed numbers this server chooses for itself and that no config
//! file sets. None grows with the input; each doc line says what it bounds.

use std::num::NonZeroUsize;
use std::time::Duration;

/// How many part targets a route's LL-HLS parts wait for the video when it
/// delivers nothing and the audio is further ahead of it than before, until
/// they are cut without it: three, the least a client's `PART-HOLD-BACK` is
/// (RFC 8216bis section 4.4.3.8).
pub(crate) const LL_HLS_ANCHOR_WAIT_PART_TARGETS: u32 = 3;

/// The `Retry-After` value, in seconds, on a `503` for a playlist or program
/// that is not ready yet: how long a client waits before asking again.
pub(crate) const RETRY_AFTER_SECS: &str = "1";

/// Longest wait for a trunk wake-up before the push loop re-checks its queued
/// flush and renegotiation work, so a lost wake cannot stall an idle source.
pub(crate) const TRUNK_WAKE_CAP: Duration = Duration::from_millis(250);

/// The longest run of lost video a `dashif_cmaf_push` output fills with
/// replacement content (the last picture held, DASH-IF Live Media Ingest
/// §6.2 item 18); a longer loss is left as a gap in the track's timeline.
pub(crate) const CMAF_PUSH_MAX_FILL: Duration = Duration::from_secs(10);

/// The longest one flush of queued messages may take before the push is
/// treated as failed and reconnected. A transport write can block on a live
/// peer that stopped consuming (SRT's `send` waits for flow-window room),
/// which must neither wedge the task nor outlive a cancel.
pub(crate) const PUSH_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a route's egress supervisor waits for an egress task to wind down
/// after its `Trunk` is replaced or the route is cancelled, before it drops
/// the task.
pub(crate) const EGRESS_REBIND_GRACE: Duration = Duration::from_secs(5);

/// The longest a graceful push close spends writing the muxer's held tail:
/// 4 s, shorter than [`EGRESS_REBIND_GRACE`], so the transport's own graceful
/// close (the SRT shutdown) still runs before the supervisor drops the task,
/// even when the peer has stopped consuming.
pub(crate) const PUSH_CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(4);

const _: () = assert!(
    PUSH_CLOSE_FLUSH_TIMEOUT.as_nanos() < EGRESS_REBIND_GRACE.as_nanos(),
    "the close flush must end inside the egress rebind grace"
);

/// The largest unflagged PCR-to-PCR step the RTSP push's RTP clock follows
/// as one time base; a larger step, either way, re-anchors the clock so the
/// RTP timestamps continue instead of jumping. ETSI TR 101 290 v1.4.1
/// Table 5.0b indicator 2.3b treats a PCR difference outside 0..=100 ms
/// without `discontinuity_indicator` as an error, and ISO/IEC 13818-1
/// §2.7.2 bounds the PCR interval at 100 ms.
pub(crate) const PCR_MAX_STEP: Duration = Duration::from_millis(100);

/// Slots a program can serve subtitle renditions in. The media playlist routes
/// are fixed per slot, so the set of subtitle renditions can be learned from
/// the stream after the router is built.
pub(crate) const MAX_SUBTITLE_RENDITIONS: usize = 8;

/// How many segments with one track taken out a program keeps for the DASH
/// viewers at the live edge: two segments of a program with four tracks.
/// Viewers further back get theirs made anew.
pub(crate) const TRACK_SEGMENTS_KEPT: usize = 8;

/// How many spliced segments a program keeps: enough for the live edge's
/// segments across every track, so a request for a segment already spliced for
/// another viewer copies nothing.
pub(crate) const SPLICED_SEGMENTS_KEPT: usize = 16;

/// Ends a WHEP session (freeing its `active_sessions` slot) once no inbound
/// datagram, valid or not, has arrived for this long. RFC 7675 (ICE consent
/// freshness) uses the same 30 s figure for how long a live session may go
/// without a fresh consent check before treating the peer as gone.
#[cfg(feature = "whep")]
pub(crate) const WHEP_INBOUND_SILENCE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a request may wait for a part, segment or playlist reload that
/// does not exist yet (RFC 8216bis §6.2.5.2 speaks of three target durations;
/// this is the default `blocking_wait_timeout_secs`).
pub(crate) const BLOCKING_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// How often an input's damage reports are summarised in the log (the default
/// `damage_log_interval_secs`): the first report of each kind is logged at once
/// and the rest of an interval as one line with a count for each kind.
pub(crate) const DAMAGE_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// How often the callers an SRT listener refused over encryption are
/// summarised in the log, after the first of each reason. A refused caller
/// tries again at once, for as long as it runs.
pub(crate) const REFUSED_CALLER_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// Whole 188-byte TS packets one `udp_push` datagram carries by default:
/// seven, the RFC 2250 §2 maximum.
pub(crate) const PUSH_DATAGRAM_PACKETS: u8 = 7;

/// The range of `datagram_packets` a `udp_push` output accepts: one whole
/// packet up to the RFC 2250 §2 maximum of seven.
pub(crate) const PUSH_DATAGRAM_PACKETS_RANGE: (u8, u8) = (1, PUSH_DATAGRAM_PACKETS);

/// Default `send_ttl` of a `udp_push` socket (both `udp://` and `rtp://`
/// destinations): one hop, the RFC 1112 default an operator raises to cross
/// routers.
pub(crate) const PUSH_SEND_TTL: u32 = 1;

/// The most samples a push's decode-order interleave holds while waiting
/// for an earlier sample of another track: 512, `InterleaveLimits::for_profile`
/// of the server profile (the origin's push interleave depth).
pub(crate) const PUSH_INTERLEAVE_HELD_SAMPLES: NonZeroUsize = match NonZeroUsize::new(512) {
    Some(value) => value,
    None => NonZeroUsize::MIN,
};

/// The most sample bytes a push's decode-order interleave holds: 64 MiB,
/// `InterleaveLimits::for_profile`'s shared 4K unit ceiling.
pub(crate) const PUSH_INTERLEAVE_HELD_BYTES: NonZeroUsize =
    match NonZeroUsize::new(64 * 1024 * 1024) {
        Some(value) => value,
        None => NonZeroUsize::MIN,
    };

/// The most media time a push's decode-order interleave waits for a track
/// that has fallen silent or ended: 1 s, the most coded audio and video meant
/// to be presented together may lie apart in a Transport Stream (Rec. ITU-T
/// H.222.0 | ISO/IEC 13818-1 §2.4.2.7, the one-second T-STD buffer delay).
/// A track that keeps sending is waited for however far behind it runs: that
/// hold is bounded only by the interleave's sample and byte limits, and a
/// limit that trips is reported as damage.
///
/// A source that pauses one track for longer than this while another goes on
/// (outside that §2.4.2.7 bound) is given up on for the pause: its samples
/// after it leave behind the others' rather than in decode order, and each
/// such event is reported as damage and counted in
/// `multimux_push_interleave_damage_total`.
pub(crate) const PUSH_INTERLEAVE_MAX_LEAD: Duration = Duration::from_secs(1);

/// The caller's bounds for a push's decode-order interleave: every push
/// transport (SRT, RTSP, RTMP and UDP/RTP) hands its muxer these values, so the order
/// the transport sees is the media's decode order rather than the order
/// samples arrived in.
#[must_use]
pub(crate) fn push_interleave_limits() -> transmux::mux_stage::InterleaveLimits {
    transmux::mux_stage::InterleaveLimits::for_profile(broadcast_core::Profile::Server)
        .with_max_held_samples(PUSH_INTERLEAVE_HELD_SAMPLES)
        .with_max_held_bytes(PUSH_INTERLEAVE_HELD_BYTES)
        .with_max_lead(PUSH_INTERLEAVE_MAX_LEAD)
}

/// Shortest time between two Picture Loss Indications a WHIP ingest sends its
/// publisher. RFC 4585 §6.3.1.4 notes an intra-picture is several times a
/// predicted picture in size, so asking more often than once a second only
/// adds load; the value holds a keyframe request back even when a viewer's own
/// PLI or a loss asks for one sooner.
#[cfg(feature = "whip")]
pub(crate) const WHIP_KEYFRAME_REQUEST_MIN_SPACING: Duration = Duration::from_secs(1);
