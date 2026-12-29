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
///
/// One `tokio::time::Instant` epoch is captured when the connection opens;
/// every `observe` passes `now = (tokio::time::Instant::now() - epoch)` and
/// every wait sleeps until `epoch + at`, so the pacer's clock is the
/// connection's own monotonic timeline (paused in tests, wall in production).
pub(crate) struct TsPacer {
    pacer: PcrPacer,
    epoch: tokio::time::Instant,
    pcr_pid: Option<u16>,
    /// The resolved pacer's largest unflagged PCR step (the caller's limits).
    pcr_step_max: Duration,
}

impl TsPacer {
    /// Build the pacer for a connection opened now.
    ///
    /// # Errors
    ///
    /// [`PacerError::Invalid`] naming the key the pacer refused.
    pub(crate) fn new(config: PacerConfig) -> Result<Self, PacerError> {
        let pcr_step_max = config.pcr_step_max;
        let pacer =
            PcrPacer::new(config).map_err(|error| PacerError::Invalid(error.to_string()))?;
        Ok(Self {
            pacer,
            epoch: tokio::time::Instant::now(),
            pcr_pid: None,
            pcr_step_max,
        })
    }

    /// The largest unflagged PCR step the pacer follows (its own limit).
    pub(crate) fn pcr_step_max(&self) -> Duration {
        self.pcr_step_max
    }

    /// The live-edge pacer on a connection opened at `epoch`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn live_edge_at(epoch: tokio::time::Instant) -> Self {
        Self {
            pacer: PcrPacer::new(pacer_defaults()).expect("live-edge preset is valid"),
            epoch,
            pcr_pid: None,
            pcr_step_max: pacer_defaults().pcr_step_max,
        }
    }

    /// The connection's monotonic clock reading.
    pub(crate) fn now(&self) -> stage::Instant {
        let elapsed = self.epoch.elapsed();
        stage::Instant::from_nanos(u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX))
    }

    /// Report a source discontinuity (a TS `discontinuity_indicator` or a
    /// `PCR_PID` change): the next PCR anchors a fresh timeline at now.
    pub(crate) fn on_discontinuity(&mut self) {
        self.pacer.on_discontinuity();
    }

    /// Feed one whole-TS-packet payload: read each packet's PCR on `pcr_pid`
    /// and return one release instant per datagram (`datagram_packets` whole
    /// TS packets each), the instant of its last packet. A `pcr_pid` change
    /// reports a discontinuity to the pacer first, so the first PCR of the
    /// new PID anchors a fresh timeline.
    pub(crate) fn observe(
        &mut self,
        packets: &[u8],
        pcr_pid: Option<u16>,
        datagram_packets: usize,
    ) -> Vec<stage::Instant> {
        if self.pcr_pid != pcr_pid {
            if self.pcr_pid.is_some() {
                self.on_discontinuity();
            }
            self.pcr_pid = pcr_pid;
        }
        let now = self.now();
        let per = datagram_packets.max(1) * TS_PACKET_SIZE;
        let per_packets = datagram_packets.max(1);
        let mut releases = Vec::new();
        let mut release = now;
        for (index, packet) in packets.chunks_exact(TS_PACKET_SIZE).enumerate() {
            let pcr = self.pcr_pid.and_then(|pid| packet_pcr(packet, pid));
            if pcr.is_some() && packet_discontinuity(packet) {
                self.pacer.on_discontinuity();
            }
            // Before the first PCR (or after a discontinuity until the next
            // PCR anchors the timeline) the pacer has no release instant yet:
            // the datagram leaves now, and the release list keeps one entry
            // per datagram so the mapping is never shifted.
            release = self.pacer.observe(pcr, now).at().unwrap_or(now);
            if (index + 1) % per_packets == 0 {
                releases.push(release);
            }
        }
        if !packets.len().is_multiple_of(per) {
            releases.push(release);
        }
        releases
    }

    /// The `tokio::time::Instant` a stage instant names on this connection's
    /// epoch.
    pub(crate) fn deadline(&self, at: stage::Instant) -> tokio::time::Instant {
        self.epoch + at.since_epoch()
    }

    /// Wait until `at` on the connection's epoch. Nothing is awaited once the
    /// instant has passed.
    pub(crate) async fn wait_until(&self, at: stage::Instant) {
        let deadline = self.deadline(at);
        let now = tokio::time::Instant::now();
        let Some(delay) = deadline.checked_duration_since(now) else {
            return;
        };
        if delay.is_zero() {
            return;
        }
        tokio::time::sleep_until(deadline).await;
    }
}

/// Why a pacer could not be built: the message [`PcrPacer::new`] returned.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PacerError {
    /// A pacer configuration value was refused by [`PcrPacer::new`].
    #[error("{0}")]
    Invalid(String),
}

/// Whether the TS packet's adaptation field sets `discontinuity_indicator`
/// (ISO/IEC 13818-1 §2.4.3.5).
fn packet_discontinuity(packet: &[u8]) -> bool {
    TsPacket::parse(packet)
        .ok()
        .and_then(|ts| ts.adaptation_field())
        .and_then(|field| field.ok())
        .is_some_and(|field| field.discontinuity_indicator)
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

#[cfg(test)]
mod clock_tests {
    use super::*;

    fn pcr_packet(pid: u16, pcr_27mhz: u64, discontinuity: bool) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = if discontinuity { 0x90 } else { 0x10 };
        let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    fn plain_packet(pid: u16) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x10;
        pkt
    }

    fn ms(n: u64) -> u64 {
        n * 27_000
    }

    /// A PCR packet carrying `discontinuity_indicator` makes the pacer anchor
    /// a fresh timeline at now: the next PCR's target is counted from now, not
    /// from the old anchor.
    #[tokio::test(start_paused = true)]
    async fn a_discontinuity_indicator_reanchors_the_pacer() {
        let mut pacer = TsPacer::new(pacer_defaults()).expect("pacer");
        let packet = pcr_packet(0x100, ms(1_000), false);
        let _ = pacer.observe(&packet, Some(0x100), 7);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let marked = pcr_packet(0x100, ms(1_040), true);
        let releases = pacer.observe(&marked, Some(0x100), 7);
        assert_eq!(releases.len(), 1);
        tokio::time::sleep(Duration::from_millis(0)).await;
        let next = pcr_packet(0x100, ms(1_080), false);
        let releases = pacer.observe(&next, Some(0x100), 7);
        let at = releases.first().expect("a release instant");
        let now = pacer.now();
        let delay = at.checked_duration_since(now).unwrap_or(Duration::ZERO);
        assert!(
            delay >= Duration::from_millis(30) && delay <= Duration::from_millis(40),
            "after the discontinuity the next PCR is paced 40 ms after now, not from the old anchor: {delay:?}"
        );
    }

    /// A PCR_PID change re-anchors the pacer the same way.
    #[tokio::test(start_paused = true)]
    async fn a_pcr_pid_change_reanchors_the_pacer() {
        let mut pacer = TsPacer::new(pacer_defaults()).expect("pacer");
        let packet = pcr_packet(0x100, ms(1_000), false);
        let _ = pacer.observe(&packet, Some(0x100), 7);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let moved = pcr_packet(0x101, ms(1_000), false);
        let releases = pacer.observe(&moved, Some(0x101), 7);
        assert_eq!(releases.len(), 1);
        let next = pcr_packet(0x101, ms(1_040), false);
        let releases = pacer.observe(&next, Some(0x101), 7);
        let at = releases.first().expect("a release instant");
        let now = pacer.now();
        let delay = at.checked_duration_since(now).unwrap_or(Duration::ZERO);
        assert!(
            delay >= Duration::from_millis(30) && delay <= Duration::from_millis(40),
            "after a PCR_PID change the next PCR is paced 40 ms after now: {delay:?}"
        );
    }

    /// A plain (unmarked) PCR continues the timeline from the original anchor.
    #[tokio::test(start_paused = true)]
    async fn a_plain_pcr_keeps_the_original_anchor() {
        let mut pacer = TsPacer::new(pacer_defaults()).expect("pacer");
        let packet = pcr_packet(0x100, ms(1_000), false);
        let _ = pacer.observe(&packet, Some(0x100), 7);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let next = pcr_packet(0x100, ms(1_040), false);
        let releases = pacer.observe(&next, Some(0x100), 7);
        let at = releases.first().expect("a release instant");
        let now = pacer.now();
        assert!(
            at.checked_duration_since(now).is_none_or(|d| d.is_zero()),
            "without a discontinuity the 40 ms PCR is already due"
        );
        let _ = plain_packet(0x100);
    }
}

#[cfg(test)]
mod datagram_release_tests {
    use super::*;

    fn pcr_packet(pid: u16, pcr_27mhz: u64) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = 0x10;
        let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    fn plain_packet(pid: u16) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
        pkt[3] = 0x10;
        pkt
    }

    /// Pacing is per datagram, not per mux chunk: a chunk splits into its
    /// datagrams and each is released at its own PCR time.
    #[tokio::test(start_paused = true)]
    async fn each_datagram_gets_its_own_pcr_release_instant() {
        let mut pacer = TsPacer::new(pacer_defaults()).expect("pacer");
        let mut chunk = Vec::new();
        chunk.extend(pcr_packet(0x100, 27_000_000)); // t0 = 0
        chunk.extend(plain_packet(0x100));
        chunk.extend(plain_packet(0x100));
        chunk.extend(pcr_packet(0x100, 27_000_000 + 27_000 * 80)); // +80 ms
        chunk.extend(plain_packet(0x100));
        let releases = pacer.observe(&chunk, Some(0x100), 1);
        assert_eq!(releases.len(), 5, "one release per datagram");
        for release in &releases[..3] {
            assert_eq!(
                release.since_epoch(),
                Duration::ZERO,
                "packets before the next PCR keep the previous target"
            );
        }
        for release in &releases[3..] {
            assert_eq!(
                release.since_epoch(),
                Duration::from_millis(80),
                "the packets after the 80 ms PCR are released at 80 ms, not with the chunk's start"
            );
        }
        // With 5-packet datagrams the chunk is one datagram: one release.
        let mut whole = TsPacer::new(pacer_defaults()).expect("pacer");
        let releases = whole.observe(&chunk, Some(0x100), 5);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].since_epoch(), Duration::from_millis(80));
    }

    /// Before the first PCR, every datagram still gets its own release (now),
    /// so the datagram-to-release mapping is not shifted: the first paced
    /// release lands on the datagram that carries the PCR, not an earlier one.
    #[tokio::test(start_paused = true)]
    async fn before_the_first_pcr_every_datagram_gets_its_own_release() {
        let mut pacer = TsPacer::new(pacer_defaults()).expect("pacer");
        let mut chunk = Vec::new();
        chunk.extend(plain_packet(0x100)); // datagram 0: no PCR yet
        chunk.extend(plain_packet(0x100)); // datagram 1: no PCR yet
        chunk.extend(pcr_packet(0x100, 27_000_000)); // datagram 2: first PCR, t0
        chunk.extend(pcr_packet(0x100, 27_000_000 + 27_000 * 80)); // datagram 3: +80 ms
        let releases = pacer.observe(&chunk, Some(0x100), 1);
        assert_eq!(
            releases.len(),
            4,
            "one release per datagram, including the ones before the first PCR"
        );
        for release in &releases[..3] {
            assert_eq!(
                release.since_epoch(),
                Duration::ZERO,
                "before the first PCR a datagram leaves at once"
            );
        }
        assert_eq!(
            releases[3].since_epoch(),
            Duration::from_millis(80),
            "the +80 ms PCR's datagram is paced 80 ms out, not shifted onto an earlier datagram"
        );
    }
}
