//! MPEG-2 transport stream over RTP — RFC 2250 §2: payload type 33 on a fixed
//! 90 kHz clock, each packet carrying whole 188-byte TS packets (at most
//! seven), and no marker bit.

use crate::error::{Error, Result};
use crate::header::RtpPacket;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;
use broadcast_core::{Parse, Serialize};
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE};

/// RFC 3551 §6 static payload type for a MPEG-2 transport stream.
pub const PAYLOAD_TYPE: u8 = 33;
/// RFC 2250 §2: a packet carries no more than seven whole TS packets.
pub const TS_PACKETS_PER_PACKET: usize = 7;
/// RFC 2250 §2's fixed RTP clock rate.
pub const CLOCK_RATE: u32 = 90_000;
/// The largest payload of one packet: [`TS_PACKETS_PER_PACKET`] TS packets.
pub const MAX_PAYLOAD: usize = TS_PACKET_SIZE * TS_PACKETS_PER_PACKET;

/// How strictly a payload's TS packets must start on the sync byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncCheck {
    /// The payload's first TS packet starts with the sync byte.
    First,
    /// Every TS packet in the payload starts with the sync byte.
    Every,
}

impl SyncCheck {
    /// Spec token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::First => "first",
            Self::Every => "every",
        }
    }
}

broadcast_core::impl_spec_display!(SyncCheck);

/// Whether `payload` is a non-empty whole number of TS packets that start on
/// the sync byte as `check` requires (RFC 2250 §2).
#[must_use]
pub fn is_aligned_ts(payload: &[u8], check: SyncCheck) -> bool {
    if payload.is_empty() || !payload.len().is_multiple_of(TS_PACKET_SIZE) {
        return false;
    }
    match check {
        SyncCheck::First => payload[0] == TS_SYNC_BYTE,
        SyncCheck::Every => payload
            .chunks_exact(TS_PACKET_SIZE)
            .all(|p| p[0] == TS_SYNC_BYTE),
    }
}

/// The aligned TS payload of an RTP datagram, as an `(offset, len)` within
/// `datagram`: past the fixed header, CSRC list and header extension and short
/// of any padding. `None` for anything that is not an RTP version 2 packet
/// carrying whole TS packets as `check` requires.
///
/// A bare TS datagram never matches: its first byte is the TS sync byte, whose
/// top two bits are not RTP version 2. The payload type is not constrained
/// here (it may be static or dynamic); a caller that plays only [`PAYLOAD_TYPE`]
/// checks it on the packet it parses.
#[must_use]
pub fn ts_payload(datagram: &[u8], check: SyncCheck) -> Option<(usize, usize)> {
    let packet = RtpPacket::parse(datagram).ok()?;
    if !is_aligned_ts(packet.payload, check) {
        return None;
    }
    let offset = packet.payload.as_ptr() as usize - datagram.as_ptr() as usize;
    Some((offset, packet.payload.len()))
}

/// A sender's MP2T packetiser: a fixed SSRC and a running sequence number.
///
/// Each packet carries up to [`TS_PACKETS_PER_PACKET`] whole TS packets at the
/// caller's timestamp, which is the same for every packet of one run: the
/// media clock is the caller's. A `ts_packets` slice that is not a whole number
/// of TS packets is an error, since RFC 2250 §2 permits only whole ones.
#[derive(Debug, Clone)]
pub struct Packetiser {
    ssrc: u32,
    seq: u16,
}

impl Packetiser {
    /// Start sending from `initial_seq` under `ssrc` (RFC 3550 §5.1).
    #[must_use]
    pub fn new(ssrc: u32, initial_seq: u16) -> Self {
        Self {
            ssrc,
            seq: initial_seq,
        }
    }

    /// The sequence number the next packet will carry.
    #[must_use]
    pub fn next_seq(&self) -> u16 {
        self.seq
    }

    /// Advances the sequence number by `packets` without building bytes: a
    /// caller that packetised ahead of sending commits a delivered packet
    /// with `advance(1)`, so a retried send keeps the sequence gapless
    /// (RFC 3550 §5.1).
    pub fn advance(&mut self, packets: u16) {
        self.seq = self.seq.wrapping_add(packets);
    }

    /// The serialised RTP packets carrying `ts_packets` at `timestamp`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a payload that is not a whole number of TS
    /// packets; nothing is consumed then.
    pub fn packetise(&mut self, ts_packets: &[u8], timestamp: u32) -> Result<Vec<Vec<u8>>> {
        if !ts_packets.len().is_multiple_of(TS_PACKET_SIZE) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "mp2t_payload_len",
                ts_packets.len() as u64,
                "not a whole number of 188-byte TS packets",
            )));
        }
        let mut packets = Vec::with_capacity(ts_packets.len().div_ceil(MAX_PAYLOAD));
        for payload in ts_packets.chunks(MAX_PAYLOAD) {
            let wire = RtpPacket {
                marker: false,
                payload_type: PAYLOAD_TYPE,
                sequence_number: self.seq.into(),
                timestamp,
                ssrc: self.ssrc.into(),
                csrc: Vec::new(),
                extension: None,
                padding: None,
                payload,
            };
            let mut out = alloc::vec![0u8; wire.serialized_len()];
            wire.serialize_into(&mut out)?;
            packets.push(out);
            self.seq = self.seq.wrapping_add(1);
        }
        Ok(packets)
    }

    /// One send's worth of a TS muxer's output as MP2T packets.
    ///
    /// A row of exactly [`MAX_PAYLOAD`] shares `timestamp`, which the caller
    /// read once; a short row is sent at its own `short_timestamp()`, because a
    /// row's timestamp is the instant of its first TS packet and a short row
    /// appended to a full one would misdate the TS packets after it.
    ///
    /// # Errors
    ///
    /// As [`packetise`](Self::packetise).
    pub fn rows(
        &mut self,
        data: &[u8],
        timestamp: u32,
        mut short_timestamp: impl FnMut() -> u32,
    ) -> Result<Vec<Vec<u8>>> {
        let mut packets: Vec<Vec<u8>> = Vec::with_capacity(data.len().div_ceil(MAX_PAYLOAD));
        for row in data.chunks(MAX_PAYLOAD) {
            let row_timestamp = if row.len() == MAX_PAYLOAD {
                timestamp
            } else {
                short_timestamp()
            };
            packets.extend(self.packetise(row, row_timestamp)?);
        }
        Ok(packets)
    }
}

/// The `a=rtpmap` value of an MP2T media section: the static payload type on
/// its fixed clock (RFC 2250 §2 over RFC 3551 §6).
#[must_use]
pub fn rtpmap() -> String {
    format!("{PAYLOAD_TYPE} MP2T/{CLOCK_RATE}")
}

/// One RTP packet's payload of an MPEG-2 TS stream and the RTP timestamp that
/// belongs on it.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp2tRtpRow {
    /// Whole 188-byte TS packets, at most [`MAX_PAYLOAD`] bytes.
    pub payload: bytes::Bytes,
    /// The RTP timestamp of this row's first byte (RFC 2250 §2).
    pub timestamp: u32,
}

/// The transmission-time RTP clock of an MPEG-2 TS payload (RFC 2250 §2;
/// ISO/IEC 13818-1 §2.4.2.3, §2.4.3.5).
///
/// For MP2T the RTP timestamp is the instant at which the first byte of the
/// packet's payload is meant to be sent, on the 90 kHz clock, not a presentation
/// time: a receiver rebuilds the TS clock and measures jitter from it
/// (RFC 2250 §2; ETSI TS 102 034 Annex A.1). Each RTP row's timestamp is
/// `initial_offset + (T - T0) / 300 mod 2^32`, where `T` is the arrival time
/// of the row's first byte on the sending programme's PCR timeline
/// ([`mpeg_ts::pcr::PcrTimeline`]: the PCRs on `pcr_pid`, interpolated
/// linearly by byte position between successive PCRs and extrapolated at the
/// last measured rate after the latest one) and `T0` is the first PCR's.
///
/// Every row is stamped the moment its payload is pushed: nothing waits for
/// a PCR that has not arrived and nothing is queued. A row whose first byte
/// comes before the first PCR (including the first PCR's own row) takes
/// `initial_offset`, so the clock starts there and runs on continuously. The
/// stamps never step back: when a PCR lands earlier than an extrapolation
/// already stamped, later rows hold at the last stamp until the timeline
/// catches up.
#[cfg(feature = "std")]
#[derive(Debug, Clone)]
pub struct Mp2tTransmissionClock {
    initial_offset: u32,
    timeline: mpeg_ts::pcr::PcrTimeline,
    last: Option<i128>,
    partial: Vec<u8>,
}

#[cfg(feature = "std")]
impl Mp2tTransmissionClock {
    /// A clock whose RTP timestamps start at `initial_offset` (RFC 3550
    /// §5.1's random origin) for the programme whose PCRs are carried on
    /// `pcr_pid` (ISO/IEC 13818-1 §2.4.4.9). An unflagged PCR step outside
    /// `0..=max_step` re-anchors the timeline
    /// ([`mpeg_ts::pcr::PcrTimeline::new`]).
    #[must_use]
    pub fn new(
        initial_offset: u32,
        pcr_pid: mpeg_ts::pid::Pid,
        max_step: core::time::Duration,
    ) -> Self {
        Self {
            initial_offset,
            timeline: mpeg_ts::pcr::PcrTimeline::new(pcr_pid, max_step),
            last: None,
            partial: Vec::new(),
        }
    }

    /// The clock's initial timestamp offset.
    #[must_use]
    pub const fn initial_offset(&self) -> u32 {
        self.initial_offset
    }

    /// The PID the clock reads PCRs from.
    #[must_use]
    pub fn pcr_pid(&self) -> mpeg_ts::pid::Pid {
        self.timeline.pcr_pid()
    }

    /// Follow the programme's PCR to `pcr_pid` (ISO/IEC 13818-1 §2.4.4.9):
    /// the first PCR on it re-anchors the timeline so the stamps continue
    /// from the last one ([`mpeg_ts::pcr::PcrTimeline::set_pid`]).
    pub fn set_pcr_pid(&mut self, pcr_pid: mpeg_ts::pid::Pid) {
        self.timeline.set_pid(pcr_pid);
    }

    /// Ingest the next bytes of the TS stream, in pieces of any size, and
    /// return the RTP rows of the whole TS packets they complete, in order,
    /// at most [`MAX_PAYLOAD`] bytes each, every one stamped immediately: one
    /// row at a time, its bytes first (its PCRs update the timeline), then
    /// its first byte's arrival time. A packet split across pushes goes out
    /// with the push that completes it. Every re-anchor and unreadable PCR of
    /// the timeline goes to `on_event`.
    pub fn push(
        &mut self,
        data: &[u8],
        mut on_event: impl FnMut(mpeg_ts::pcr::PcrEvent),
    ) -> Vec<Mp2tRtpRow> {
        let joined;
        let bytes: &[u8] = if self.partial.is_empty() {
            data
        } else {
            joined = [self.partial.as_slice(), data].concat();
            &joined
        };
        let (packets, tail) = bytes.split_at(bytes.len() - bytes.len() % TS_PACKET_SIZE);
        let mut out = Vec::with_capacity(packets.len().div_ceil(MAX_PAYLOAD));
        for row in packets.chunks(MAX_PAYLOAD) {
            let start = self.timeline.ingested();
            self.timeline.push(row, &mut on_event);
            let since_first = self
                .timeline
                .time_at(start)
                .zip(self.timeline.first_time())
                .map(|(time, first)| time - first);
            let time = match (since_first, self.last) {
                (Some(time), Some(last)) => Some(time.max(last)),
                (time, last) => time.or(last),
            };
            self.last = time;
            let timestamp = time.map_or(self.initial_offset, |ticks| self.timestamp_at(ticks));
            out.push(Mp2tRtpRow {
                payload: bytes::Bytes::copy_from_slice(row),
                timestamp,
            });
        }
        self.partial.clear();
        self.partial.extend_from_slice(tail);
        out
    }

    /// The RTP timestamp `ticks` (27 MHz) after the first PCR:
    /// `initial_offset + ticks / 300`, wrapped to 32 bits.
    fn timestamp_at(&self, ticks: i128) -> u32 {
        const SPACE: broadcast_common::modular::Modulus =
            broadcast_common::modular::Modulus::new::<32>();
        let ticks_90k = ticks.div_euclid(i128::from(broadcast_common::clock33::PCR_EXT_MODULUS));
        let add = i64::try_from(ticks_90k).unwrap_or(i64::MAX);
        SPACE.add_signed(u64::from(self.initial_offset), add) as u32
    }
}
