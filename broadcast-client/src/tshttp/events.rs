use alloc::string::String;
use core::time::Duration;

use transmux::DemuxEvent;

/// Host action produced by the session (T1, T6, T8, T9, T12, T13).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Action {
    /// Open (or reopen) the configured URL.
    Open {
        /// URL to open.
        url: String,
    },
    /// Wait `after`, then reopen.
    Reconnect {
        /// Delay before reopen.
        after: Duration,
    },
    /// Drop the current connection.
    Abort,
}

/// Starvation classification (T14, T15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum StarveKind {
    /// Bytes flowing but no sample.
    Data,
    /// No bytes.
    NoData,
}

impl StarveKind {
    /// Spec label for this kind.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::NoData => "no-data",
        }
    }
}

broadcast_core::impl_spec_display!(StarveKind);

/// Session event (T2-T15).
///
/// Neither `PartialEq` nor `Deserialize` is implemented: [`DemuxEvent`]
/// (transmux) has no structural equality and no serde support, so an `Event`
/// carrying one can be neither compared nor reconstructed. With the `serde`
/// feature an `Event` serializes only; [`Event::Demux`] serializes as the
/// bare variant tag, without its payload.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// Demuxer event (T5, T14).
    Demux(Box<DemuxEvent>),
    /// Content the demuxer skipped, altered or repaired — the one
    /// [`broadcast_core::damage::Damage`] report, delivered in order with the
    /// events around it. Whether a report also stops the session is decided by the
    /// [`Session`](crate::Session), in one place for every source
    /// ([`crate::Config::damage_policy`]).
    Damage(broadcast_core::damage::Damage),
    /// Stall notice (T11).
    StallNotice {
        /// How long the stall has lasted.
        stalled: Duration,
    },
    /// Starvation (T14, T15).
    Starved(StarveKind),
    /// Not found response (T3): `410 Gone`, otherwise `404`.
    NotFound,
    /// Connected (T2).
    Connected,
    /// Finite resource: expected body byte count (VOD).
    Finite {
        /// Expected body bytes.
        expected_bytes: u64,
    },
    /// Stream ended cleanly (VOD).
    Ended,
    /// The demuxer refused a sample whose timing cannot be represented (a
    /// PTS with no DTS, ISO/IEC 13818-1 §2.4.3.7 leaves the pair open). The
    /// stream is intact otherwise; the affected sample is the one dropped.
    DemuxError(transmux::Error),
    /// The connection was lost; the reconnect (T9) or the `Reconnect` action follows.
    ConnectionLost {
        /// Why.
        cause: crate::LossCause,
    },
    /// Reconnecting (T9).
    Reconnecting {
        /// Attempt number.
        attempt: u32,
    },
    /// The session gave up after [`Config::max_reconnect_attempts`](crate::TsHttpConfig::max_reconnect_attempts)
    /// failed attempts in a row, none of which played media (T9).
    GaveUp {
        /// The failed attempts that led here.
        attempts: u32,
    },
}

#[cfg(feature = "serde")]
#[derive(serde::Serialize)]
enum EventSerde {
    StallNotice { stalled: Duration },
    Starved(StarveKind),
    NotFound,
    Connected,
    Finite { expected_bytes: u64 },
    Ended,
    ConnectionLost { cause: &'static str },
    Reconnecting { attempt: u32 },
    GaveUp { attempts: u32 },
    DemuxError { reason: String },
    Damage { report: String },
}

#[cfg(feature = "serde")]
#[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
impl serde::Serialize for Event {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Demux(_) => serializer.serialize_unit_variant("Event", 0, "Demux"),
            Self::Damage(damage) => EventSerde::Damage {
                report: damage.to_string(),
            }
            .serialize(serializer),
            Self::StallNotice { stalled } => {
                EventSerde::StallNotice { stalled: *stalled }.serialize(serializer)
            }
            Self::Starved(k) => EventSerde::Starved(*k).serialize(serializer),
            Self::NotFound => EventSerde::NotFound.serialize(serializer),
            Self::Connected => EventSerde::Connected.serialize(serializer),
            Self::Finite { expected_bytes } => EventSerde::Finite {
                expected_bytes: *expected_bytes,
            }
            .serialize(serializer),
            Self::Ended => EventSerde::Ended.serialize(serializer),
            Self::ConnectionLost { cause } => EventSerde::ConnectionLost {
                cause: cause.name(),
            }
            .serialize(serializer),
            Self::Reconnecting { attempt } => {
                EventSerde::Reconnecting { attempt: *attempt }.serialize(serializer)
            }
            Self::GaveUp { attempts } => EventSerde::GaveUp {
                attempts: *attempts,
            }
            .serialize(serializer),
            Self::DemuxError(error) => EventSerde::DemuxError {
                reason: error.to_string(),
            }
            .serialize(serializer),
        }
    }
}
