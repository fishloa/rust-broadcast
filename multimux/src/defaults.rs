//! The small fixed numbers this server chooses for itself and that no config
//! file sets. None grows with the input; each doc line says what it bounds.

use std::time::Duration;

/// The `Retry-After` value, in seconds, on a `503` for a playlist or program
/// that is not ready yet: how long a client waits before asking again.
pub(crate) const RETRY_AFTER_SECS: &str = "1";

/// Longest wait for a trunk wake-up before the push loop re-checks its queued
/// flush and renegotiation work, so a lost wake cannot stall an idle source.
pub(crate) const TRUNK_WAKE_CAP: Duration = Duration::from_millis(250);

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

/// How long an unparked resource request may wait on its first resolve to
/// learn whether the resource is one it must park for (a part or segment not
/// produced yet). It only has to be long enough for the engine to answer
/// `Await` once; the real wait, under the route's blocking pool, follows.
pub(crate) const PARK_PROBE: Duration = Duration::from_millis(1);
