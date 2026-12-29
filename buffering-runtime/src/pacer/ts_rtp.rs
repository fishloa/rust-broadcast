//! The one sans-IO RTP sender of an MPEG-2 TS stream (RFC 2250 §2): the TS
//! packets of one push message in, the RTP packets to send and the RTCP
//! sender reports (RFC 3550 §6.4.1) out.
//!
//! The modules that push a transport stream over RTP (the RTP-over-UDP and
//! the RTSP interleaved push of `multimux`) both run this sender: the
//! connection's SSRC and RTP clock origin, its initial timestamp offset, its
//! running sequence number, the rows of up to seven TS packets and their
//! transmission-time stamps
//! ([`rtp_packet::payload::mp2t::Mp2tTransmissionClock`]), the packet and
//! octet counts, and when a sender report is due.
//!
//! Sans-IO: the pacer's release instants and the wall clock are the caller's.
//! The sender chooses no number; [`TsRtpSenderConfig`] carries the origins,
//! and each `plan` gives the caller's release schedule.

use alloc::vec::Vec;
use broadcast_common::modular::Modulus;
use broadcast_core::Serialize as _;
use broadcast_core::stage::Instant;
use core::time::Duration;
use rtp_packet::payload::mp2t::{MAX_PAYLOAD, Packetiser, TS_PACKETS_PER_PACKET};
use rtp_packet::rtcp::SenderReport;
use rtp_packet::{Ssrc, payload};
use transmux::rtp::{Mp2tRtpRow, Mp2tTransmissionClock};

/// The 32-bit space an RTP timestamp counts in (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// The 90 kHz MP2T RTP clock (RFC 2250 §2) as a timescale.
const RTP_CLOCK: broadcast_core::timescale::Timescale =
    broadcast_core::timescale!(payload::mp2t::CLOCK_RATE);

/// NTP seconds between the Unix and NTP epochs (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 2_208_988_800;

/// Bits in the fractional word of an NTP timestamp (RFC 3550 §6.4.1;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
const NTP_FRACTION_BITS: u32 = 32;

/// How often a push sends an RTCP sender report (RFC 3550 §6.2;
/// `private/specs-verified/rtp/rtcp-packet/rtcp.md`).
pub const RTCP_SENDER_REPORT_INTERVAL: Duration = Duration::from_secs(5);

/// The numbers one RTP-over-TS sender is built with: the caller's.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct TsRtpSenderConfig {
    /// The stream's SSRC (RFC 3550 §5.1).
    pub ssrc: u32,
    /// The first sequence number (RFC 3550 §5.1).
    pub initial_seq: u16,
    /// The stream's initial RTP timestamp offset (RFC 3550 §5.1).
    pub initial_offset: u32,
    /// The largest unflagged PCR step the transmission clock follows as one
    /// time base before re-anchoring (ISO/IEC 13818-1 §2.7.2 bounds the PCR
    /// interval; the caller's pacer limit is the same value).
    pub pcr_max_step: Duration,
}

impl TsRtpSenderConfig {
    /// A configuration with the given origins and the caller's largest
    /// unflagged PCR step.
    #[must_use]
    pub const fn for_stream(
        ssrc: u32,
        initial_seq: u16,
        initial_offset: u32,
        pcr_max_step: Duration,
    ) -> Self {
        Self {
            ssrc,
            initial_seq,
            initial_offset,
            pcr_max_step,
        }
    }
}

/// One RTP packet of a message: the wire bytes, the row's timestamp, the
/// payload's TS octets and the instant the pacer releases it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TsRtpPacket {
    /// The serialised RTP packet.
    pub bytes: Vec<u8>,
    /// The RTP timestamp (transmission time of the payload's first byte).
    pub timestamp: u32,
    /// The sequence number the packet carries.
    pub sequence: u16,
    /// The payload's octets (a whole number of 188-byte TS packets).
    pub octets: usize,
    /// The instant the packet may leave, if the caller gave a schedule.
    pub release: Option<Instant>,
}

/// Why a message could not be packetised: its length is not a whole number
/// of 188-byte TS packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("push payload is not a whole number of 188-byte TS packets")]
pub struct NotTsAligned;

/// One RTP-over-TS sender: the connection's packetiser, its transmission
/// clock and its sender-report state.
#[derive(Debug, Clone)]
pub struct TsRtpSender {
    config: TsRtpSenderConfig,
    packetiser: Packetiser,
    clock: Option<Mp2tTransmissionClock>,
    /// The RTP timestamp and send instant of the last packet sent, for the
    /// periodic report's RTP field (RFC 3550 §6.4.1).
    last_packet: Option<(u32, Instant)>,
    /// The RTP timestamp of the first packet sent.
    first_row: Option<u32>,
    /// Packets and payload octets sent (RFC 3550 §6.4.1).
    packet_count: u32,
    octet_count: u32,
    /// The time of the last sender report written.
    last_report: Option<Instant>,
    /// The sender report of the start of the stream (the first packet's
    /// timestamp) is owed once that packet goes out.
    report_owed: bool,
}

impl TsRtpSender {
    /// A fresh sender of a connection's stream.
    #[must_use]
    pub fn new(config: TsRtpSenderConfig) -> Self {
        Self {
            config,
            packetiser: Packetiser::new(config.ssrc, config.initial_seq),
            clock: None,
            last_packet: None,
            first_row: None,
            packet_count: 0,
            octet_count: 0,
            last_report: None,
            report_owed: false,
        }
    }

    /// The stream's SSRC.
    #[must_use]
    pub const fn ssrc(&self) -> u32 {
        self.config.ssrc
    }

    /// The sequence number the next packet will carry.
    #[must_use]
    pub fn next_sequence(&self) -> u16 {
        self.packetiser.next_seq()
    }

    /// The first packet's RTP timestamp, once one has been sent.
    #[must_use]
    pub const fn first_row(&self) -> Option<u32> {
        self.first_row
    }

    /// The time of the last sender report written, if any.
    #[must_use]
    pub const fn last_report(&self) -> Option<Instant> {
        self.last_report
    }

    /// The stream's packet and payload-octet counts (RFC 3550 §6.4.1).
    #[must_use]
    pub const fn counts(&self) -> (u32, u32) {
        (self.packet_count, self.octet_count)
    }

    /// The report of the stream's start is owed once a packet goes out.
    pub fn owe_first_report(&mut self) {
        self.report_owed = true;
    }

    /// The rows of one message: `ts` (whole 188-byte TS packets) and the
    /// release instants the caller's pacer gave, one per output packet in
    /// order. Each row is packetised at the transmission time of its first
    /// byte (RFC 2250 §2), `datagram_packets` whole TS packets each (1 to
    /// 7). The sequence numbers follow [`Self::next_sequence`] and are
    /// committed only by [`Self::sent`], so a message retried after a failed
    /// send keeps the sequence gapless.
    ///
    /// # Errors
    ///
    /// [`NotTsAligned`] when `ts` is not a whole number of TS packets.
    pub fn plan(
        &mut self,
        payload: &[u8],
        pcr_pid: Option<mpeg_ts::pid::Pid>,
        releases: &[Instant],
        datagram_packets: usize,
    ) -> Result<Vec<TsRtpPacket>, NotTsAligned> {
        if !payload.len().is_multiple_of(mpeg_ts::ts::TS_PACKET_SIZE) {
            return Err(NotTsAligned);
        }
        let max_row = (datagram_packets.clamp(1, TS_PACKETS_PER_PACKET)
            * mpeg_ts::ts::TS_PACKET_SIZE)
            .clamp(mpeg_ts::ts::TS_PACKET_SIZE, MAX_PAYLOAD);
        let rows = self.rows(payload, pcr_pid, max_row);
        let mut packetiser = self.packetiser.clone();
        let mut packets = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let timestamp = row.timestamp;
            let octets = row.payload.len();
            let sequence = packetiser.next_seq();
            let bytes = packetiser
                .packetise(&row.payload, timestamp)
                .map_err(|_| NotTsAligned)?;
            if let Some(bytes) = bytes.into_iter().next() {
                packets.push(TsRtpPacket {
                    bytes,
                    timestamp,
                    sequence,
                    octets,
                    release: releases.get(index).copied(),
                });
            }
        }
        Ok(packets)
    }

    /// The rows of `ts` at most `max_row` bytes each: the transmission
    /// clock's rows when the PCR PID is known, else rows of the initial
    /// timestamp.
    fn rows(
        &mut self,
        ts: &[u8],
        pcr_pid: Option<mpeg_ts::pid::Pid>,
        max_row: usize,
    ) -> Vec<Mp2tRtpRow> {
        if let Some(pcr_pid) = pcr_pid {
            match &mut self.clock {
                Some(clock) => clock.set_pcr_pid(pcr_pid),
                None => {
                    self.clock = Some(Mp2tTransmissionClock::new(
                        self.config.initial_offset,
                        pcr_pid,
                        self.config.pcr_max_step,
                    ));
                }
            }
        }
        let mut out = Vec::new();
        for piece in ts.chunks(max_row) {
            match &mut self.clock {
                Some(clock) => {
                    for row in clock.push(piece, |_| {}) {
                        for sub in row.payload.chunks(max_row) {
                            out.push(Mp2tRtpRow {
                                payload: bytes::Bytes::copy_from_slice(sub),
                                timestamp: row.timestamp,
                            });
                        }
                    }
                }
                None => {
                    for sub in piece.chunks(max_row) {
                        out.push(Mp2tRtpRow {
                            payload: bytes::Bytes::copy_from_slice(sub),
                            timestamp: self.config.initial_offset,
                        });
                    }
                }
            }
        }
        out
    }

    /// Notes that `packet` left the wire at `now`: advances the sequence
    /// number, counts it and its payload octets, and notes the first row's
    /// timestamp.
    pub fn sent(&mut self, packet: &TsRtpPacket, now: Instant) {
        self.sent_fields(packet.timestamp, packet.sequence, packet.octets, now);
    }

    /// [`Self::sent`] for a packet planned by this sender and then written:
    /// the sequence number, RTP timestamp, payload octets and send instant.
    pub fn sent_fields(&mut self, timestamp: u32, sequence: u16, octets: usize, now: Instant) {
        if self.packetiser.next_seq() == sequence {
            self.packetiser.advance(1);
        }
        self.packet_count = self.packet_count.wrapping_add(1);
        self.octet_count = self
            .octet_count
            .wrapping_add(u32::try_from(octets).unwrap_or(u32::MAX));
        if self.first_row.is_none() {
            self.first_row = Some(timestamp);
            self.report_owed = true;
        }
        self.last_packet = Some((timestamp, now));
    }

    /// The RTP timestamp of a sender report at `now`: the last packet's
    /// timestamp advanced by the time elapsed since it was sent, on the
    /// 90 kHz clock (RFC 3550 §6.4.1).
    #[must_use]
    pub fn report_timestamp(&self, now: Instant) -> u32 {
        let (base, elapsed_ticks) = match self.last_packet {
            Some((stamp, at)) => {
                let elapsed = now.saturating_duration_since(at);
                let ticks = broadcast_core::timescale::from_duration(
                    elapsed,
                    RTP_CLOCK,
                    broadcast_core::timescale::Rounding::Floor,
                );
                (stamp, ticks)
            }
            None => (self.config.initial_offset, 0),
        };
        u32::try_from(RTP_TIMESTAMP_SPACE.add(u64::from(base), elapsed_ticks)).unwrap_or(base)
    }

    /// Whether a periodic sender report is due at `now`: the first report
    /// after the initial one each [`RTCP_SENDER_REPORT_INTERVAL`].
    #[must_use]
    pub fn periodic_due(&self, now: Instant) -> bool {
        self.last_report.is_some()
            && now.saturating_duration_since(self.last_report.unwrap_or(now))
                >= RTCP_SENDER_REPORT_INTERVAL
    }

    /// One serialised sender report (RFC 3550 §6.4.1) under the stream's
    /// SSRC, pairing the wall clock `wall` (time since the Unix epoch, the
    /// caller's) with `rtp_timestamp`.
    pub fn report_bytes_at(
        &self,
        rtp_timestamp: u32,
        wall: Duration,
    ) -> Result<Vec<u8>, rtp_packet::rtcp::Error> {
        let ntp_msw = wall.as_secs().wrapping_add(NTP_UNIX_EPOCH_OFFSET_SECS) as u32;
        let ntp_lsw = ((u64::from(wall.subsec_nanos()) << NTP_FRACTION_BITS)
            / broadcast_core::units::NANOS_PER_SEC) as u32;
        let report = SenderReport::new(
            Ssrc::new(self.config.ssrc),
            ntp_msw,
            ntp_lsw,
            rtp_timestamp,
            self.packet_count,
            self.octet_count,
            Vec::new(),
        );
        let mut bytes = alloc::vec![0u8; report.serialized_len()];
        let written = report.serialize_into(&mut bytes)?;
        bytes.truncate(written);
        Ok(bytes)
    }

    /// The report owed for the stream's start is still owed: its RTP
    /// timestamp is the first packet's, once that packet went out.
    #[must_use]
    pub fn owes_first_report(&self) -> bool {
        self.report_owed && self.first_row.is_some()
    }

    /// Serialises the sender report of the stream's start (its RTP timestamp
    /// is the first packet's) without committing it: call [`Self::reported`]
    /// once its send succeeded (a cut-off send leaves it owed).
    pub fn first_report(&self, wall: Duration) -> Option<Result<Vec<u8>, rtp_packet::rtcp::Error>> {
        if !self.report_owed {
            return None;
        }
        let first = self.first_row?;
        Some(self.report_bytes_at(first, wall))
    }

    /// Whether a sender report is due at `now`: each
    /// [`RTCP_SENDER_REPORT_INTERVAL`] after the last one, or, when
    /// `report_first`, the first one at all (the RTSP push's rule: the report
    /// of the start, written after the message that carried it).
    #[must_use]
    pub fn report_due(&self, now: Instant, report_first: bool) -> bool {
        self.periodic_due(now) || (report_first && self.last_report.is_none())
    }

    /// Serialises the sender report due at `now` (its RTP timestamp
    /// extrapolated from the last packet) without committing it.
    pub fn due_report(
        &self,
        wall: Duration,
        now: Instant,
    ) -> Result<Vec<u8>, rtp_packet::rtcp::Error> {
        let rtp_timestamp = self.report_timestamp(now);
        self.report_bytes_at(rtp_timestamp, wall)
    }

    /// Notes that the report of the start was written: not owed any more.
    pub fn reported_first(&mut self, now: Instant) {
        self.report_owed = false;
        self.last_report = Some(now);
    }

    /// Notes that a report was written at `now`.
    pub fn reported(&mut self, now: Instant) {
        self.last_report = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_packet(pid: u8) -> [u8; 188] {
        let mut p = [0xFFu8; 188];
        p[0] = 0x47;
        p[1] = pid;
        p[2] = 0;
        p[3] = 0x10;
        p
    }

    #[test]
    fn a_planned_message_keeps_the_sequence_gapless_until_sent() {
        let mut sender = TsRtpSender::new(TsRtpSenderConfig::for_stream(
            7,
            100,
            5000,
            Duration::from_millis(100),
        ));
        let ts: Vec<u8> = (0..3).flat_map(ts_packet).collect();
        let planned = sender.plan(&ts, None, &[], 1).expect("plan");
        assert_eq!(planned.len(), 3, "one TS packet per datagram at max_row 1");
        assert_eq!(planned[0].sequence, 100);
        assert_eq!(planned[1].sequence, 101);
        assert_eq!(planned[2].sequence, 102);
        assert_eq!(sender.next_sequence(), 100, "planning commits nothing");
        // A retry plans the same sequence numbers.
        let retry = sender.plan(&ts, None, &[], 1).expect("retry plan");
        assert_eq!(retry[1].sequence, 101);
        // One delivered packet advances the sequence by exactly one.
        sender.sent(&planned[0], Instant::from_nanos(0));
        assert_eq!(sender.next_sequence(), 101);
        assert_eq!(sender.counts(), (1, 188));
        assert_eq!(sender.first_row(), Some(5000));
    }

    #[test]
    fn the_first_report_is_owed_once_the_first_packet_went_out() {
        let mut sender = TsRtpSender::new(TsRtpSenderConfig::for_stream(
            7,
            0,
            5000,
            Duration::from_millis(100),
        ));
        assert!(!sender.owes_first_report());
        let ts: Vec<u8> = ts_packet(0).to_vec();
        let planned = sender.plan(&ts, None, &[], 7).expect("plan");
        sender.sent(&planned[0], Instant::from_nanos(0));
        assert!(sender.owes_first_report());
        let report = sender
            .first_report(Duration::from_secs(0))
            .expect("owed")
            .expect("serialises");
        assert!(report.len() >= 28, "an SR with no report blocks");
        assert!(sender.owes_first_report(), "not committed until reported");
        sender.reported_first(Instant::from_nanos(0));
        assert!(!sender.owes_first_report());
        assert!(sender.first_report(Duration::from_secs(0)).is_none());
    }

    #[test]
    fn a_payload_not_whole_ts_packets_is_refused() {
        let mut sender = TsRtpSender::new(TsRtpSenderConfig::for_stream(
            1,
            0,
            0,
            Duration::from_millis(100),
        ));
        assert!(matches!(
            sender.plan(&[0u8; 100], None, &[], 7),
            Err(NotTsAligned)
        ));
    }

    #[test]
    fn the_counts_wrap_at_the_32_bit_boundary() {
        let mut sender = TsRtpSender::new(TsRtpSenderConfig::for_stream(
            1,
            0,
            1234,
            Duration::from_millis(100),
        ));
        sender.packet_count = u32::MAX;
        sender.octet_count = u32::MAX - 1;
        let packet = TsRtpPacket {
            bytes: Vec::new(),
            timestamp: 1,
            sequence: 0,
            octets: 3,
            release: None,
        };
        sender.sent(&packet, Instant::from_nanos(0));
        assert_eq!(sender.packet_count, 0);
        assert_eq!(sender.octet_count, 1);
    }

    #[test]
    fn the_report_timestamp_extrapolates_from_the_last_packet() {
        let base = Instant::from_nanos(1_000_000_000);
        let mut sender = TsRtpSender::new(TsRtpSenderConfig::for_stream(
            1,
            0,
            1234,
            Duration::from_millis(100),
        ));
        assert_eq!(sender.report_timestamp(base), 1234);
        sender.last_packet = Some((1000, base));
        let stamp = sender.report_timestamp(base.saturating_add(Duration::from_millis(100)));
        assert_eq!(stamp, 1000 + 9000);
    }
}
