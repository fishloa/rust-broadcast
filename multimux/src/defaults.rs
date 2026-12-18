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
