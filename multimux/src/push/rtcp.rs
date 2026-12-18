//! RTCP sender reports shared by the RTP push transports (RTSP and RTP over
//! UDP): RFC 3550 §6.4.1 (sender report) and §6.2 (report interval).
//!
//! Both transports count RTP packets and octets, stamp the report's RTP field
//! with the stream's 90 kHz clock (RFC 2250 §2) extrapolated from the last
//! packet written, and serialise one [`SenderReport`](rtp_packet::rtcp::SenderReport).
//! This module is that one builder; the transports own only the delivery path
//! (RTCP interleaved on channel 1 for RTSP, port + 1 for RTP over UDP).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use broadcast_common::modular::Modulus;
use broadcast_core::Serialize as _;
use rtp_packet::Ssrc;
use rtp_packet::rtcp::SenderReport;

/// How often a push sends an RTCP sender report (RFC 3550 §6.2;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
pub const RTCP_SENDER_REPORT_INTERVAL: Duration = Duration::from_secs(5);

/// The 90 kHz MP2T RTP clock (RFC 2250 §2) as a timescale.
const RTP_CLOCK: broadcast_core::timescale::Timescale =
    broadcast_core::timescale!(rtp_packet::payload::mp2t::CLOCK_RATE);

/// The 32-bit space an RTP timestamp wraps in (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// NTP seconds between the Unix and NTP epochs (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 2_208_988_800;

/// Bits in the fractional word of an NTP timestamp (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_FRACTION_BITS: u32 = 32;

/// The RTP packets and octets sent and the time of the last sender report.
#[derive(Debug, Clone, Default)]
pub(crate) struct SenderState {
    last_report: Option<Instant>,
    packet_count: u32,
    octet_count: u32,
}

impl SenderState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Count one RTP packet carrying `octets` payload octets.
    pub(crate) fn count_packet(&mut self, octets: usize) {
        self.packet_count = self.packet_count.wrapping_add(1);
        self.octet_count = self
            .octet_count
            .wrapping_add(u32::try_from(octets).unwrap_or(u32::MAX));
    }

    /// The time of the last sender report, if any has been written.
    pub(crate) fn last_report(&self) -> Option<Instant> {
        self.last_report
    }

    /// Note that a sender report was written at `at`.
    pub(crate) fn reported(&mut self, at: Instant) {
        self.last_report = Some(at);
    }

    /// Whether a periodic sender report is due at `now`: the first report
    /// after the initial one each [`RTCP_SENDER_REPORT_INTERVAL`].
    pub(crate) fn periodic_due(&self, now: Instant) -> bool {
        self.last_report.is_some()
            && now.saturating_duration_since(self.last_report.unwrap_or(now))
                >= RTCP_SENDER_REPORT_INTERVAL
    }

    /// The RTP timestamp of a sender report sent at `now`: the last packet's
    /// timestamp (or `initial_offset` before any) advanced by the wall time
    /// elapsed since that packet was sent, on the 90 kHz clock, wrapping at
    /// 32 bits (RFC 3550 §6.4.1).
    pub(crate) fn report_timestamp(
        now: Instant,
        last_packet: Option<(u32, Instant)>,
        initial_offset: u32,
    ) -> u32 {
        let (base, elapsed_ticks) = match last_packet {
            Some((stamp, at)) => {
                let elapsed = now.saturating_duration_since(at);
                let ticks = broadcast_core::timescale::from_duration(
                    elapsed,
                    RTP_CLOCK,
                    broadcast_core::timescale::Rounding::Floor,
                );
                (stamp, ticks)
            }
            None => (initial_offset, 0),
        };
        u32::try_from(RTP_TIMESTAMP_SPACE.add(u64::from(base), elapsed_ticks)).unwrap_or(base)
    }

    /// One serialised RFC 3550 §6.4.1 sender report under `ssrc`, pairing the
    /// wall clock read now with `rtp_timestamp`.
    pub(crate) fn report_bytes(
        &self,
        ssrc: u32,
        rtp_timestamp: u32,
    ) -> Result<Vec<u8>, rtp_packet::rtcp::Error> {
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let ntp_msw = wall.as_secs().wrapping_add(NTP_UNIX_EPOCH_OFFSET_SECS) as u32;
        let ntp_lsw = ((u64::from(wall.subsec_nanos()) << NTP_FRACTION_BITS)
            / broadcast_core::units::NANOS_PER_SEC) as u32;
        let report = SenderReport::new(
            Ssrc::new(ssrc),
            ntp_msw,
            ntp_lsw,
            rtp_timestamp,
            self.packet_count,
            self.octet_count,
            Vec::new(),
        );
        let mut bytes = vec![0u8; report.serialized_len()];
        let written = report.serialize_into(&mut bytes)?;
        bytes.truncate(written);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counts_wrap_at_the_32_bit_boundary() {
        let mut state = SenderState::new();
        state.packet_count = u32::MAX;
        state.octet_count = u32::MAX - 1;
        state.count_packet(3);
        assert_eq!(state.packet_count, 0);
        assert_eq!(state.octet_count, 1);
    }

    #[test]
    fn the_report_timestamp_extrapolates_from_the_last_packet() {
        let base = Instant::now();
        assert_eq!(SenderState::report_timestamp(base, None, 1234), 1234);
        let stamp =
            SenderState::report_timestamp(base + Duration::from_millis(100), Some((1000, base)), 0);
        assert_eq!(stamp, 1000 + 9000);
    }
}
