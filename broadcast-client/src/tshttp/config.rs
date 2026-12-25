use core::time::Duration;

use broadcast_net::backoff::{BackoffSteps, RetryLimit};
use broadcast_net::timeouts::Timeouts;

use crate::events::ReadAhead;
use crate::source::fetch::retry::ReconnectTimer;
use transmux::{RtpStreamLimits, TsDemuxLimits};

/// The stall, retry and read-ahead configuration of the sources that run on the TS-over-HTTP
/// policy.
///
/// [`Config::new`] and `crate::Session::open` refuse an inconsistent configuration with a typed
/// [`ConfigError`]; neither repairs a value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Config {
    /// Start timeout, measured from `Open` (T6, T20).
    pub start_timeout: Duration,
    /// Stall notice threshold (T11, T14, T15).
    pub stall_notice: Duration,
    /// Stall reconnect threshold (T12); must exceed
    /// `stall_notice`.
    pub stall_reconnect: Duration,
    /// Backoff schedule (T9); the step table must not be empty.
    pub backoff: BackoffSteps,
    /// How long a connection must stay up before its retry series restarts from its first step
    /// (see [`broadcast_net::backoff::ConnectionState`]).
    pub healthy_connection: Duration,
    /// Minimum spacing between two consecutive `Open`s after a connection
    /// that played and then ended (T8); a floor only when that connection
    /// lasted less than this interval, so a long-lived stream still
    /// reconnects with no delay.
    pub min_reconnect_interval: Duration,
    /// Optional read-ahead limit, shared by every pull source (TS-over-HTTP,
    /// HLS, DASH, Smooth, RTSP over interleaved TCP): how far media may run
    /// ahead of the playback position before the session stops pulling it. The
    /// caller passes it to [`Config::new`]: [`ReadAhead::Unlimited`] is the caller's explicit
    /// choice never to pace; the library chooses no numbers. It lives here because this configuration carries the
    /// knobs every pull source shares.
    pub read_ahead: ReadAhead,
    /// The TS demux bounds applied to every TS-carrying source (TS-over-HTTP,
    /// SRT, UDP, classic-TS HLS): the PES ceiling, the probe backlogs and the
    /// unattributed buffer. A caller whose input is a network stream sets a
    /// PES ceiling and gets the demux's `DiscontinuityKind::BudgetExceeded`
    /// event for an access unit above it. The default keeps the values the
    /// demuxer used before they became the caller's: no PES ceiling, 4 MiB of
    /// probe backlog per PID and no total, 4 MiB for unclaimed PIDs. It lives
    /// here because this configuration carries the knobs every pull source
    /// shares.
    pub ts_demux: TsDemuxLimits,
    /// The RTP depacketiser bounds of every RTP-carrying source (RTSP, RTP
    /// with an SDP): the access-unit buffer, the reorder window and the
    /// packet reorder depth. The default keeps the values the depacketiser
    /// used before they became the caller's: 4 MiB, 256 units, 16 packets.
    /// Its `max_loss_events` is replaced by `Config::max_queued_events`.
    pub rtp: RtpStreamLimits,
    /// Samples the RTSP A/V aligner holds while it places the tracks; past it
    /// the oldest are released unaligned. Default 256, the value the aligner
    /// used before it became the caller's.
    pub rtp_align_held_samples: usize,
    /// What each damage report means: `Report` (the default for everything)
    /// keeps playing and publishes [`crate::Event::Damage`]; `Fail`
    /// ends the session with a [`transmux::Error::Damage`] carrying the same
    /// report. The library chooses no policy: this is the caller's decision
    /// (`docs/API-CONVENTIONS.md` § Best-effort reading). A [`crate::Session`] ignores this field and
    /// builds every source from [`crate::Config::damage_policy`].
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// Failed attempts in a row, with no media played in between, after which the session gives up
    /// with one fatal `Event::Error` (`ErrorKind::ReconnectAttemptsExhausted`) instead of retrying.
    /// [`RetryLimit::Forever`] retries without end, which is what a live stream wants: the backoff
    /// bounds the rate, never the number of attempts; the caller states the choice. A connection
    /// that played before it ended does not count, so a healthy stream that reconnects is never
    /// given up on.
    pub max_reconnect_attempts: RetryLimit,
    /// Longest [`crate::Event::ServerRefused`] reason, in bytes (cut on a UTF-8 character
    /// boundary), and longest RTMP status code reported; shared by every source.
    pub max_refused_reason_bytes: usize,
    /// Longest wait a `Retry-After` header is honoured for by every pull source; a larger value
    /// is clamped to it.
    pub max_retry_after: Duration,
    /// The smallest span a timer of this configuration may have, which keeps a zero or tiny
    /// value from spinning a host loop. It must be non-zero, and the start timeout, the stall
    /// notice, the read-ahead slice, the notice repeat and every backoff entry must be at least
    /// it, and the stall-reconnect threshold at least it after the notice:
    /// [`Config::validate`] refuses a configuration that is not, it never raises a value.
    pub min_span: Duration,
    /// Presentation time one queued read-ahead entry covers; consecutive samples in one slice
    /// share an entry, so the queue is the read-ahead window divided by this.
    pub read_ahead_slice: Duration,
    /// Most entries the read-ahead queue holds, whatever the window.
    pub max_read_ahead_slices: usize,
    /// How long after the first stall notice the next one is due; the wait then grows by
    /// [`Config::stall_notice_growth`] after each. Shared by every source that reports a stall
    /// (TS-over-HTTP, RTMP and RTSP).
    pub stall_notice_repeat: Duration,
    /// The factor each repeat of a stall notice waits longer than the one before; at least 1.
    pub stall_notice_growth: u32,
    /// Most stall notices one RTSP poll emits when it runs late for several of them, at least 1.
    /// TS-over-HTTP and RTMP emit one per poll.
    pub max_stall_notices_per_poll: u32,
}

const STALL_NOTICE_DIVISOR: u32 = 2;

impl Config {
    /// A configuration from the caller's spans, bounds and read-ahead limit; damage is reported
    /// and reconnects follow the caller's `max_reconnect_attempts` limit.
    ///
    /// # Errors
    ///
    /// The [`ConfigError`] [`Config::validate`] reports for the values given.
    pub fn new(
        timings: crate::bounds::TsHttpTimings,
        bounds: crate::bounds::TsHttpBounds,
        read_ahead: ReadAhead,
    ) -> Result<Self, ConfigError> {
        let config = Self {
            start_timeout: timings.start_timeout,
            stall_notice: timings.stall_notice,
            stall_reconnect: timings.stall_reconnect,
            backoff: bounds.backoff,
            healthy_connection: bounds.healthy_connection,
            min_reconnect_interval: timings.min_reconnect_interval,
            read_ahead,
            ts_demux: bounds.ts_demux,
            rtp: bounds.rtp,
            rtp_align_held_samples: bounds.rtp_align_held_samples,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            max_reconnect_attempts: bounds.max_reconnect_attempts,
            max_retry_after: timings.max_retry_after,
            max_refused_reason_bytes: bounds.max_refused_reason_bytes,
            read_ahead_slice: timings.read_ahead_slice,
            min_span: timings.min_span,
            max_read_ahead_slices: bounds.max_read_ahead_slices,
            stall_notice_repeat: timings.stall_notice_repeat,
            stall_notice_growth: bounds.stall_notice_growth,
            max_stall_notices_per_poll: bounds.max_stall_notices_per_poll,
        };
        config.validate()?;
        Ok(config)
    }

    /// Take the start timeout from `timeouts.connect` (the whole first-byte
    /// budget, bounding a connection that sends bytes but no media) and the
    /// stall-reconnect threshold from `timeouts.read_idle`, with the notice
    /// threshold at half of it. The backoff fields are left as they are; a result that is below
    /// [`Config::min_span`] is refused by [`Config::validate`], not raised.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        let reconnect = timeouts.read_idle;
        self.start_timeout = timeouts.connect;
        self.stall_notice = reconnect / STALL_NOTICE_DIVISOR;
        self.stall_reconnect = reconnect;
        self
    }

    /// Set the start timeout (`T6`, `T20`).
    #[must_use]
    pub fn with_start_timeout(mut self, start_timeout: Duration) -> Self {
        self.start_timeout = start_timeout;
        self
    }

    /// Set the stall notice threshold (`T11`, `T14`, `T15`).
    #[must_use]
    pub fn with_stall_notice(mut self, stall_notice: Duration) -> Self {
        self.stall_notice = stall_notice;
        self
    }

    /// Set the stall reconnect threshold (`T12`).
    #[must_use]
    pub fn with_stall_reconnect(mut self, stall_reconnect: Duration) -> Self {
        self.stall_reconnect = stall_reconnect;
        self
    }

    /// Set the backoff schedule (`T9`).
    #[must_use]
    pub fn with_backoff(mut self, backoff: BackoffSteps) -> Self {
        self.backoff = backoff;
        self
    }

    /// Set the healthy-connection span.
    #[must_use]
    pub fn with_healthy_connection(mut self, healthy_connection: Duration) -> Self {
        self.healthy_connection = healthy_connection;
        self
    }

    /// Set the minimum reconnect interval (`T8`).
    #[must_use]
    pub fn with_min_reconnect_interval(mut self, min_reconnect_interval: Duration) -> Self {
        self.min_reconnect_interval = min_reconnect_interval;
        self
    }

    /// Set the read-ahead limit ([`ReadAhead`]), which every pull source
    /// honours. `ReadAhead::Unlimited`, the caller's explicit choice, never paces a source.
    #[must_use]
    pub fn with_read_ahead(mut self, read_ahead: ReadAhead) -> Self {
        self.read_ahead = read_ahead;
        self
    }

    /// Set the give-up ceiling on failed attempts in a row.
    #[must_use]
    pub fn with_max_reconnect_attempts(mut self, max_reconnect_attempts: RetryLimit) -> Self {
        self.max_reconnect_attempts = max_reconnect_attempts;
        self
    }

    /// Set the stall notice schedule (see [`Config::stall_notice_repeat`]).
    #[must_use]
    pub fn with_stall_notice_schedule(
        mut self,
        repeat: Duration,
        growth: u32,
        max_per_poll: u32,
    ) -> Self {
        self.stall_notice_repeat = repeat;
        self.stall_notice_growth = growth;
        self.max_stall_notices_per_poll = max_per_poll;
        self
    }

    /// Set the TS demux bounds (see [`Config::ts_demux`]).
    #[must_use]
    pub fn with_ts_demux(mut self, ts_demux: TsDemuxLimits) -> Self {
        self.ts_demux = ts_demux;
        self
    }

    /// Set what each damage report means (see [`Config::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }
}

/// Reason a [`Config`] is rejected by [`Config::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ConfigError {
    /// `start_timeout` is zero.
    ZeroStartTimeout,
    /// `stall_notice` is zero.
    ZeroStallNotice,
    /// `stall_reconnect` is zero.
    ZeroStallReconnect,
    /// `stall_reconnect` is not at least `min_span` after `stall_notice`.
    StallReconnectNotAfterNotice,
    /// `read_ahead_slice` is zero.
    ZeroReadAheadSlice,
    /// `max_read_ahead_slices` is zero.
    ZeroMaxReadAheadSlices,
    /// `stall_notice_repeat` is zero.
    ZeroStallNoticeRepeat,
    /// `stall_notice_growth` is zero.
    ZeroStallNoticeGrowth,
    /// `max_stall_notices_per_poll` is zero.
    ZeroMaxStallNoticesPerPoll,
    /// `backoff.steps` is empty.
    EmptyBackoff,
    /// A `backoff.steps` entry is zero.
    ZeroBackoffEntry,
    /// `min_span` is zero, which removes the floor every timer relies on.
    ZeroMinSpan,
    /// `start_timeout` is below `min_span`.
    StartTimeoutBelowMinSpan,
    /// `stall_notice` is below `min_span`.
    StallNoticeBelowMinSpan,
    /// `read_ahead_slice` is below `min_span`.
    ReadAheadSliceBelowMinSpan,
    /// `stall_notice_repeat` is below `min_span`.
    StallNoticeRepeatBelowMinSpan,
    /// A `backoff.steps` entry is below `min_span`.
    BackoffEntryBelowMinSpan,
    /// `backoff` is not a schedule the retry driver can run with (for example a cap above the
    /// largest accepted delay).
    BackoffNotRunnable,
}

impl ConfigError {
    /// Label for this error.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::ZeroStartTimeout => "start_timeout is zero",
            Self::ZeroStallNotice => "stall_notice is zero",
            Self::ZeroStallReconnect => "stall_reconnect is zero",
            Self::StallReconnectNotAfterNotice => {
                "stall_reconnect is not at least min_span after stall_notice"
            }
            Self::ZeroReadAheadSlice => "read_ahead_slice is zero",
            Self::ZeroMaxReadAheadSlices => "max_read_ahead_slices is zero",
            Self::ZeroStallNoticeRepeat => "stall_notice_repeat is zero",
            Self::ZeroStallNoticeGrowth => "stall_notice_growth is zero",
            Self::ZeroMaxStallNoticesPerPoll => "max_stall_notices_per_poll is zero",
            Self::EmptyBackoff => "backoff.steps is empty",
            Self::ZeroBackoffEntry => "backoff.steps has a zero entry",
            Self::ZeroMinSpan => "min_span is zero",
            Self::StartTimeoutBelowMinSpan => "start_timeout is below min_span",
            Self::StallNoticeBelowMinSpan => "stall_notice is below min_span",
            Self::ReadAheadSliceBelowMinSpan => "read_ahead_slice is below min_span",
            Self::StallNoticeRepeatBelowMinSpan => "stall_notice_repeat is below min_span",
            Self::BackoffEntryBelowMinSpan => "backoff.steps has an entry below min_span",
            Self::BackoffNotRunnable => "backoff is not a runnable retry schedule",
        }
    }
}

broadcast_core::impl_spec_display!(ConfigError);

impl core::error::Error for ConfigError {}

impl Config {
    /// Check the configuration for values that would stall or spin the
    /// session.
    ///
    /// # Errors
    /// The first violated rule, in field order.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.min_span.is_zero() {
            return Err(ConfigError::ZeroMinSpan);
        }
        if self.start_timeout.is_zero() {
            return Err(ConfigError::ZeroStartTimeout);
        }
        if self.stall_notice.is_zero() {
            return Err(ConfigError::ZeroStallNotice);
        }
        if self.stall_reconnect.is_zero() {
            return Err(ConfigError::ZeroStallReconnect);
        }
        if self.start_timeout < self.min_span {
            return Err(ConfigError::StartTimeoutBelowMinSpan);
        }
        if self.stall_notice < self.min_span {
            return Err(ConfigError::StallNoticeBelowMinSpan);
        }
        if self.stall_reconnect < self.stall_notice.saturating_add(self.min_span) {
            return Err(ConfigError::StallReconnectNotAfterNotice);
        }
        if self.read_ahead_slice.is_zero() {
            return Err(ConfigError::ZeroReadAheadSlice);
        }
        if self.max_read_ahead_slices == 0 {
            return Err(ConfigError::ZeroMaxReadAheadSlices);
        }
        if self.stall_notice_repeat.is_zero() {
            return Err(ConfigError::ZeroStallNoticeRepeat);
        }
        if self.stall_notice_growth == 0 {
            return Err(ConfigError::ZeroStallNoticeGrowth);
        }
        if self.max_stall_notices_per_poll == 0 {
            return Err(ConfigError::ZeroMaxStallNoticesPerPoll);
        }
        if self.backoff.steps.is_empty() {
            return Err(ConfigError::EmptyBackoff);
        }
        if self.backoff.steps.contains(&Duration::ZERO) {
            return Err(ConfigError::ZeroBackoffEntry);
        }
        if self.read_ahead_slice < self.min_span {
            return Err(ConfigError::ReadAheadSliceBelowMinSpan);
        }
        if self.stall_notice_repeat < self.min_span {
            return Err(ConfigError::StallNoticeRepeatBelowMinSpan);
        }
        if self.backoff.steps.iter().any(|step| *step < self.min_span) {
            return Err(ConfigError::BackoffEntryBelowMinSpan);
        }
        ReconnectTimer::new(&self.backoff, self.healthy_connection, 0)
            .map_err(|_| ConfigError::BackoffNotRunnable)?;
        Ok(())
    }
}
