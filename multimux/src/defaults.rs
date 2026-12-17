//! The small fixed numbers this server chooses for itself and that no config
//! file sets. None grows with the input; each doc line says what it bounds.

use std::time::Duration;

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

/// Slots a program can serve subtitle renditions in. The media playlist routes
/// are fixed per slot, so the set of subtitle renditions can be learned from
/// the stream after the router is built.
pub(crate) const MAX_SUBTITLE_RENDITIONS: usize = 8;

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

/// Fraction of the RTP frame interval over which the RTSP push spreads one
/// access unit's packets: the whole interval, so no frame leaves as a burst
/// (issue #5019).
pub(crate) const RTSP_PUSH_PACING_SPREAD: (u32, u32) = (1, 1);

/// Longest an RTSP push RTP packet may be held past its frame's due time
/// (100 ms, one 10 fps frame).
pub(crate) const RTSP_PUSH_PACING_MAX_HOLD: Duration = Duration::from_millis(100);

/// Largest frame the RTSP push spreads as a frame; a bigger one is spread the
/// same way and reported as [`RtpPacingEvent::Overflow`](buffering_runtime::pacer::RtpPacingEvent::Overflow)
/// (1 024 packets, about 1.4 MB of MP2T at seven TS packets per RTP packet).
pub(crate) const RTSP_PUSH_PACING_MAX_BURST: usize = 1_024;

/// Frame interval the RTSP push assumes until two frames establish the
/// learned one (40 ms, one 25 fps frame).
pub(crate) const RTSP_PUSH_PACING_INITIAL_INTERVAL: Duration = Duration::from_millis(40);

/// Lag past the frame's due time before the RTSP push reports a frame late
/// (5 ms).
pub(crate) const RTSP_PUSH_PACING_LATE_THRESHOLD: Duration = Duration::from_millis(5);
