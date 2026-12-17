//! Typed errors. Nothing in this crate panics on input; invalid
//! configuration is the only failure and is reported by value.

/// Which configuration field failed validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ConfigField {
    /// `JitterConfig::min_window_us` shorter than two intervals.
    MinWindow,
    /// `JitterConfig::interval_us` is zero.
    Interval,
    /// `bucket` or `buckets` is zero, or `max` exceeds the histogram range.
    Bucket,
    /// `forget_q15` is not below 32768 (1.0 in Q15).
    Forget,
    /// `quantile_permille` is zero or above 1000.
    Quantile,
    /// `min <= initial <= max` does not hold (or `min` is zero).
    Order,
    /// `max_samples` below the minimum deque capacity.
    Capacity,
    /// `starve_threshold` not below `min`, or `nodata_after` zero.
    Threshold,
    /// A Q8 multiplier is zero.
    Multiplier,
    /// `outlier` is zero.
    Outlier,
    /// `decay` is zero.
    Decay,
    /// `discontinuity` is zero.
    Discontinuity,
    /// `max_step_down_per_s` is zero.
    Slew,
    /// `track_silence_timeout` is zero.
    TrackSilence,
    /// `granularity_decay` is zero.
    GranularityDecay,
    /// `event_queue_cap` is zero.
    EventQueue,
    /// `max_tracks` is zero.
    MaxTracks,
    /// Pacer offset cap is zero.
    PacerMaxAnchorOffset,
    /// Pacer drift-rebase interval is zero.
    PacerDriftInterval,
    /// Pacer drift-rebase tolerance is zero.
    PacerDriftTolerance,
    /// Pacer PCR step limit is zero.
    PacerStep,
    /// Pacer behind threshold is zero.
    PacerBehind,
    /// Pacer offset settle time is zero.
    PacerOffsetSettle,
    /// Pacer latency decay window count is zero.
    PacerLatencyDecay,
    /// Pacer slew rate is zero.
    PacerSlewRate,
    /// Two pacer values contradict each other.
    PacerOrdering,
    /// RTP send pacer spread is zero over zero, above one, or a hold is zero.
    RtpSpread,
    /// RTP send pacer initial interval, late threshold or hold is zero, or
    /// the burst bound is zero.
    RtpBounds,
    /// RTP send pacer late threshold is not above the drift deadband.
    RtpLateThreshold,
    /// An RTP clock rate is zero.
    RtpClockRate,
}

impl ConfigField {
    /// Stable label for the field.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::MinWindow => "min_window",
            Self::Interval => "interval",
            Self::Bucket => "bucket",
            Self::Forget => "forget",
            Self::Quantile => "quantile",
            Self::Order => "order",
            Self::Capacity => "capacity",
            Self::Threshold => "threshold",
            Self::Multiplier => "multiplier",
            Self::Outlier => "outlier",
            Self::Decay => "decay",
            Self::Discontinuity => "discontinuity",
            Self::Slew => "slew",
            Self::TrackSilence => "track_silence",
            Self::GranularityDecay => "granularity_decay",
            Self::EventQueue => "event_queue_cap",
            Self::MaxTracks => "max_tracks",
            Self::PacerMaxAnchorOffset => "max_anchor_offset",
            Self::PacerDriftInterval => "drift_rebase_interval",
            Self::PacerDriftTolerance => "drift_rebase_tolerance",
            Self::PacerStep => "pcr_step_max",
            Self::PacerBehind => "behind_threshold",
            Self::PacerOffsetSettle => "offset_settle",
            Self::PacerLatencyDecay => "latency_decay_windows",
            Self::PacerSlewRate => "max_slew_rate",
            Self::PacerOrdering => "pacer_ordering",
            Self::RtpSpread => "rtp_spread",
            Self::RtpBounds => "rtp_bounds",
            Self::RtpLateThreshold => "late_threshold",
            Self::RtpClockRate => "rtp_clock_rate",
        }
    }
}
broadcast_core::impl_spec_display!(ConfigField);

/// Construction / validation failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Error {
    /// A configuration field is out of range.
    #[error("invalid configuration: {0}")]
    InvalidConfig(ConfigField),
    /// `min_window` is zero (a zero-length sliding window has no minimum).
    #[error("zero-length minimum window")]
    ZeroLengthWindow,
}
