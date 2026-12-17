//! PCR pacing of the TS packets a push transport sends (issue #5018).
//!
//! Every multimux TS push target (RTSP, UDP and RTP) hands each TS packet it
//! produces to [`TsPacer`]. The pacer reads the output's PCRs on the programme
//! PID (ISO/IEC 13818-1 §2.4.3.5, §2.4.4.9) and asks
//! [`buffering_runtime::pacer::PcrPacer`] when each packet may leave: the
//! target is `anchor + (PCR - anchor PCR) / 27 MHz`, so the datagrams leave
//! spread over the stream's PCR span instead of in one burst. Nothing is
//! re-timed and no PCR is rewritten.
//!
//! The schedule lives in `buffering-runtime`; this module only feeds it the
//! PCR of each packet and waits for the release instant, sleeping with
//! tokio's timer on the current monotonic base (`tokio::time::Instant::now`).
//!
//! The limits are the caller's: a [`PacerSpec`] holds the optional `pacer`
//! keys of a route config over the live-edge PCR preset
//! [`pacer_defaults`].

use std::time::Duration;

use broadcast_common::clock33::Clock27;
use broadcast_core::stage;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};

/// The route's `pacer` keys: pacing limits over the live-edge PCR preset
/// ([`pacer_defaults`]). Every key is optional; an absent key keeps the
/// preset's value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PacerSpec {
    /// Maximum distance a release target may sit from the arrival clock
    /// before the pacer re-anchors.
    pub max_anchor_offset: Option<Duration>,
    /// Wall time over which clock offsets are gathered before a drift
    /// correction.
    pub drift_rebase_interval: Option<Duration>,
    /// Deadband of the drift correction.
    pub drift_rebase_tolerance: Option<Duration>,
    /// Maximum signed PCR step accepted without re-anchoring.
    pub pcr_step_max: Option<Duration>,
    /// Lag past the target before a packet is counted behind.
    pub behind_threshold: Option<Duration>,
    /// Wall time every reading must stay past `behind_threshold` before a
    /// re-anchor.
    pub offset_settle: Option<Duration>,
    /// Latency the pacer may add to smooth a bursty arrival; zero keeps the
    /// live edge.
    pub latency_budget: Option<Duration>,
    /// Drift windows whose largest need the held latency decays toward.
    pub latency_decay_windows: Option<u32>,
    /// Fastest a downward anchor movement may proceed, per second of wall
    /// time.
    pub max_slew_rate: Option<Duration>,
}

/// The live-edge PCR pacing preset every TS push target starts from: the
/// `buffering_runtime::pacer::PacerConfig::for_profile` numbers, whose
/// latency budget is zero.
#[must_use]
pub fn pacer_defaults() -> PacerConfig {
    PacerConfig::for_profile(broadcast_core::Profile::Server)
}

impl PacerSpec {
    /// Set [`Self::max_anchor_offset`].
    #[must_use]
    pub fn with_max_anchor_offset(mut self, value: std::time::Duration) -> Self {
        self.max_anchor_offset = Some(value);
        self
    }
    /// Set [`Self::drift_rebase_interval`].
    #[must_use]
    pub fn with_drift_rebase_interval(mut self, value: std::time::Duration) -> Self {
        self.drift_rebase_interval = Some(value);
        self
    }
    /// Set [`Self::drift_rebase_tolerance`].
    #[must_use]
    pub fn with_drift_rebase_tolerance(mut self, value: std::time::Duration) -> Self {
        self.drift_rebase_tolerance = Some(value);
        self
    }
    /// Set [`Self::pcr_step_max`].
    #[must_use]
    pub fn with_pcr_step_max(mut self, value: std::time::Duration) -> Self {
        self.pcr_step_max = Some(value);
        self
    }
    /// Set [`Self::behind_threshold`].
    #[must_use]
    pub fn with_behind_threshold(mut self, value: std::time::Duration) -> Self {
        self.behind_threshold = Some(value);
        self
    }
    /// Set [`Self::offset_settle`].
    #[must_use]
    pub fn with_offset_settle(mut self, value: std::time::Duration) -> Self {
        self.offset_settle = Some(value);
        self
    }
    /// Set [`Self::latency_budget`]; zero keeps the live edge.
    #[must_use]
    pub fn with_latency_budget(mut self, value: std::time::Duration) -> Self {
        self.latency_budget = Some(value);
        self
    }
    /// Set [`Self::latency_decay_windows`].
    #[must_use]
    pub fn with_latency_decay_windows(mut self, value: u32) -> Self {
        self.latency_decay_windows = Some(value);
        self
    }
    /// Set [`Self::max_slew_rate`].
    #[must_use]
    pub fn with_max_slew_rate(mut self, value: std::time::Duration) -> Self {
        self.max_slew_rate = Some(value);
        self
    }
}

impl Default for PacerSpec {
    fn default() -> Self {
        Self::live_edge()
    }
}

impl PacerSpec {
    /// The live-edge preset with no override.
    #[must_use]
    pub fn live_edge() -> Self {
        Self {
            max_anchor_offset: None,
            drift_rebase_interval: None,
            drift_rebase_tolerance: None,
            pcr_step_max: None,
            behind_threshold: None,
            offset_settle: None,
            latency_budget: None,
            latency_decay_windows: None,
            max_slew_rate: None,
        }
    }

    /// A spec holding exactly `config`'s values.
    #[must_use]
    pub(crate) fn from_config(config: PacerConfig) -> Self {
        Self {
            max_anchor_offset: Some(config.max_anchor_offset),
            drift_rebase_interval: Some(config.drift_rebase_interval),
            drift_rebase_tolerance: Some(config.drift_rebase_tolerance),
            pcr_step_max: Some(config.pcr_step_max),
            behind_threshold: Some(config.behind_threshold),
            offset_settle: Some(config.offset_settle),
            latency_budget: Some(config.latency_budget),
            latency_decay_windows: Some(config.latency_decay_windows),
            max_slew_rate: Some(config.max_slew_rate),
        }
    }

    /// Resolve the overrides over [`pacer_defaults`] and check the result.
    ///
    /// # Errors
    ///
    /// The name of the first `pacer` key whose value the pacer refuses.
    pub fn resolve(&self) -> Result<PacerConfig, &'static str> {
        let mut config = pacer_defaults();
        if let Some(value) = self.max_anchor_offset {
            config = config
                .with_max_anchor_offset(value)
                .map_err(|_| "max_anchor_offset")?;
        }
        if let Some(value) = self.drift_rebase_interval {
            config = config
                .with_drift_rebase_interval(value)
                .map_err(|_| "drift_rebase_interval")?;
        }
        if let Some(value) = self.drift_rebase_tolerance {
            config = config
                .with_drift_rebase_tolerance(value)
                .map_err(|_| "drift_rebase_tolerance")?;
        }
        if let Some(value) = self.pcr_step_max {
            config = config
                .with_pcr_step_max(value)
                .map_err(|_| "pcr_step_max")?;
        }
        if let Some(value) = self.behind_threshold {
            config = config
                .with_behind_threshold(value)
                .map_err(|_| "behind_threshold")?;
        }
        if let Some(value) = self.offset_settle {
            config = config
                .with_offset_settle(value)
                .map_err(|_| "offset_settle")?;
        }
        if let Some(value) = self.latency_budget {
            config = config
                .with_latency_budget(value)
                .map_err(|_| "latency_budget")?;
        }
        if let Some(value) = self.latency_decay_windows {
            config = config
                .with_latency_decay_windows(value)
                .map_err(|_| "latency_decay_windows")?;
        }
        if let Some(value) = self.max_slew_rate {
            config = config
                .with_max_slew_rate(value)
                .map_err(|_| "max_slew_rate")?;
        }
        Ok(config)
    }
}

/// The PCR pacer of one push connection.
pub(crate) struct TsPacer {
    pacer: Option<PcrPacer>,
    release: Option<stage::Instant>,
    pcr_pid: Option<u16>,
    last_wake: stage::Instant,
}

impl TsPacer {
    /// Build the pacer from checked limits.
    ///
    /// # Errors
    ///
    /// The name of the key the pacer refused (never on a validated [`PacerSpec`]).
    pub(crate) fn new(spec: PacerSpec) -> Result<Self, &'static str> {
        let config = spec.resolve()?;
        Ok(Self {
            pacer: Some(PcrPacer::new(config).map_err(|_| "pacer")?),
            release: None,
            pcr_pid: None,
            last_wake: stage::Instant::ZERO,
        })
    }

    /// A pacer built from limits already checked (a validated config).
    pub(crate) fn new_infallible(config: PacerConfig) -> Self {
        Self {
            pacer: PcrPacer::new(config).ok(),
            release: None,
            pcr_pid: None,
            last_wake: stage::Instant::ZERO,
        }
    }

    /// The live-edge pacer.
    pub(crate) fn live_edge() -> Self {
        Self::new_infallible(pacer_defaults())
    }

    /// Feed one muxed chunk of whole TS packets, read the PCR of each packet
    /// on `pcr_pid`, and keep the release instant of the chunk's last packet:
    /// the time at which every packet it emits may be sent.
    pub(crate) fn observe(&mut self, packets: &[u8], pcr_pid: Option<u16>, now: stage::Instant) {
        self.pcr_pid = pcr_pid;
        let mut release = self.release;
        for packet in packets.chunks_exact(TS_PACKET_SIZE) {
            let pcr = self.pcr_pid.and_then(|pid| packet_pcr(packet, pid));
            if let Some(at) = self
                .pacer
                .as_mut()
                .and_then(|pacer| pacer.observe(pcr, now).at())
            {
                release = Some(at);
            }
        }
        self.release = release;
    }

    /// Wait until the last observed chunk may be sent. Nothing is awaited
    /// before the first PCR, or once its release instant has passed.
    pub(crate) async fn wait(&mut self) {
        let Some(at) = self.release else {
            return;
        };
        let base = std::time::Instant::now();
        let now = stage::Instant::from_instant(base, base).max(self.last_wake);
        let Some(delay) = at.checked_duration_since(now) else {
            return;
        };
        if delay.is_zero() {
            return;
        }
        tokio::time::sleep(delay).await;
        self.last_wake = now.checked_add(delay).unwrap_or(now);
    }
}

/// The PCR of a TS packet when it is carried on `pcr_pid` and decodes to a
/// valid 27 MHz clock value (ISO/IEC 13818-1 §2.4.3.5).
fn packet_pcr(packet: &[u8], pcr_pid: u16) -> Option<Clock27> {
    let ts = TsPacket::parse(packet).ok()?;
    if ts.header.pid.value() != pcr_pid {
        return None;
    }
    let field = ts.adaptation_field()?.ok()?;
    field.pcr?.to_clock27().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_live_edge_preset_starts_from_the_zero_budget_profile_preset() {
        let config = pacer_defaults();
        assert_eq!(
            config,
            PacerConfig::for_profile(broadcast_core::Profile::Server)
        );
        assert!(config.latency_budget.is_zero());
        assert_eq!(PacerSpec::live_edge().resolve(), Ok(config));
    }

    #[test]
    fn an_override_replaces_one_key_and_a_zero_is_refused_by_name() {
        let spec = PacerSpec {
            latency_budget: Some(Duration::from_millis(50)),
            ..PacerSpec::live_edge()
        };
        assert_eq!(
            spec.resolve().expect("valid").latency_budget,
            Duration::from_millis(50)
        );
        let bad = PacerSpec {
            behind_threshold: Some(Duration::ZERO),
            ..PacerSpec::live_edge()
        };
        assert_eq!(bad.resolve(), Err("behind_threshold"));
    }
}
