//! A synthetic constant-rate transport stream for the H.222.0 §2.4.2 T-STD
//! tests, laid out so every byte's arrival time is exact by hand.
//!
//! The transport rate is 1 000 000 byte/s and every PCR is written as
//! `27 × i''` (H.222.0 §2.4.2.3 equation 2-1), where `i''` is the index of the
//! byte holding the last bit of `program_clock_reference_base`. Equation 2-4
//! then gives `t(i) = i` microseconds for every byte `i`: packet `k` spans
//! bytes `188k ..= 188k + 187`, so it is complete at `188k + 187` µs, and a
//! PCR in packet `k` is byte `188k + 10`.

use broadcast_core::Serialize;
use dvb_si::descriptors::any::DescriptorLoop;
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
use mpeg_ts::pid::Pid;

pub const PACKET: usize = 188;
const PAYLOAD: usize = 184;
/// 27 MHz ticks per byte at 1 000 000 byte/s.
const TICKS_PER_BYTE: u64 = 27;
/// Byte offset of the last bit of `program_clock_reference_base` in a packet
/// whose adaptation field starts at byte 4 (H.222.0 Table 2-6).
const PCR_BASE_LAST_BYTE: u64 = 10;
/// Null packets before the PSI, for TR 101 290 sync acquisition.
const SYNC_LEAD: usize = 5;
pub const PID_PMT: u16 = 0x0020;
pub const PID_PCR: u16 = 0x01FF;

pub struct Synth {
    pub packets: Vec<[u8; PACKET]>,
    cc: std::collections::BTreeMap<u16, u8>,
}

impl Synth {
    /// Five null packets (TR 101 290 1.1 acquires sync on the fifth), the PAT
    /// and a PMT for program 1 with `PCR_PID` 0x01FF and the given streams,
    /// then PCR twice (the clock needs two for equation 2-5): the first
    /// stream packet is packet 9.
    pub fn new(streams: &[(StreamType, u16)]) -> Self {
        let streams: Vec<_> = streams
            .iter()
            .map(|&(kind, pid)| (kind, pid, &[][..]))
            .collect();
        Self::with_descriptors(&streams)
    }

    /// [`Self::new`] with each stream's ES_info descriptor bytes.
    pub fn with_descriptors(streams: &[(StreamType, u16, &[u8])]) -> Self {
        let mut synth = Self {
            packets: Vec::new(),
            cc: std::collections::BTreeMap::new(),
        };
        for _ in 0..SYNC_LEAD {
            synth.null();
        }
        let pat = PatSection::new(
            1,
            0,
            true,
            0,
            0,
            vec![PatEntry::new(1, Pid::from_const(PID_PMT))],
        );
        synth.section(0, &serialized(&pat));
        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(PID_PCR),
            DescriptorLoop::default(),
            streams
                .iter()
                .map(|&(kind, pid, descriptors)| {
                    PmtStream::new(kind, Pid::from_const(pid), DescriptorLoop::new(descriptors))
                })
                .collect(),
        );
        synth.section(PID_PMT, &serialized(&pmt));
        synth.pcr();
        synth.pcr();
        synth
    }

    /// Arrival time of packet `k`'s last byte, in microseconds.
    pub fn packet_end_micros(k: usize) -> u64 {
        (k * PACKET + PACKET - 1) as u64
    }

    fn cc(&mut self, pid: u16) -> u8 {
        let entry = self.cc.entry(pid).or_insert(0);
        let value = *entry;
        *entry = (value + 1) & 0x0F;
        value
    }

    fn push(&mut self, pid: u16, pusi: bool, adaptation: Option<Vec<u8>>, payload: &[u8]) {
        assert!(payload.len() <= PAYLOAD);
        let mut packet = [0xFF_u8; PACKET];
        packet[0] = 0x47;
        packet[1] = (u8::from(pusi) << 6) | ((pid >> 8) as u8 & 0x1F);
        packet[2] = pid as u8;
        let stuffing = PAYLOAD - payload.len();
        let adaptation = match adaptation {
            Some(body) => Some(body),
            None if stuffing > 0 => Some(vec![0x00]),
            None => None,
        };
        let has_payload = !payload.is_empty();
        let control = match (adaptation.is_some(), has_payload) {
            (true, true) => 0b11,
            (true, false) => 0b10,
            _ => 0b01,
        };
        let cc = if has_payload {
            self.cc(pid)
        } else {
            self.cc.get(&pid).copied().unwrap_or(0).wrapping_sub(1) & 0x0F
        };
        packet[3] = (control << 4) | cc;
        let mut at = 4;
        if let Some(body) = adaptation {
            let length = PAYLOAD - payload.len() - 1;
            packet[at] = length as u8;
            at += 1;
            if length > 0 {
                packet[at..at + body.len()].copy_from_slice(&body);
                at += length;
            }
        }
        packet[at..at + payload.len()].copy_from_slice(payload);
        self.packets.push(packet);
    }

    /// An adaptation-only packet on `PID_PCR` with `PCR = 27 × i''`.
    pub fn pcr(&mut self) {
        let index = (self.packets.len() * PACKET) as u64 + PCR_BASE_LAST_BYTE;
        let pcr = index * TICKS_PER_BYTE;
        let base = pcr / 300;
        let ext = (pcr % 300) as u16;
        let af = vec![
            0x10,
            (base >> 25) as u8,
            (base >> 17) as u8,
            (base >> 9) as u8,
            (base >> 1) as u8,
            (((base & 1) as u8) << 7) | 0x7E | ((ext >> 8) as u8 & 1),
            ext as u8,
        ];
        self.push(PID_PCR, false, Some(af), &[]);
    }

    /// A null packet.
    pub fn null(&mut self) {
        self.push(0x1FFF, false, None, &[0xFF; PAYLOAD]);
    }

    /// Pad with PCR packets until packet `k` is the next one written. The
    /// T-STD times a byte from the PCRs on both sides of it (equation 2-5),
    /// so after PCR packet `k` the model has reached byte `188k + 10`.
    pub fn idle_until(&mut self, k: usize) {
        while self.packets.len() < k {
            self.pcr();
        }
    }

    fn section(&mut self, pid: u16, section: &[u8]) {
        let mut payload = vec![0u8];
        payload.extend_from_slice(section);
        payload.resize(PAYLOAD, 0xFF);
        self.push(pid, true, None, &payload);
    }

    /// One PES packet with a PTS (H.222.0 Table 2-21): a 14-byte header
    /// (`PES_header_data_length` 5) then `payload` bytes, written as full
    /// 184-byte payloads with adaptation stuffing in the last packet.
    /// `exact_length = false` writes `PES_packet_length = 0`.
    pub fn pes(&mut self, pid: u16, stream_id: u8, pts: u64, payload: usize, exact_length: bool) {
        self.pes_bytes(pid, stream_id, pts, &vec![0xA5; payload], exact_length);
    }

    /// One PES packet with no PTS or DTS (`PTS_DTS_flags` 00, a 9-byte
    /// header), exact `PES_packet_length`.
    pub fn pes_untimed(&mut self, pid: u16, stream_id: u8, payload: usize) {
        let length = 3 + payload;
        let mut bytes = vec![
            0x00,
            0x00,
            0x01,
            stream_id,
            (length >> 8) as u8,
            length as u8,
            0x80,
            0x00,
            0x00,
        ];
        bytes.extend(std::iter::repeat_n(0xA5, payload));
        for (index, chunk) in bytes.chunks(PAYLOAD).enumerate() {
            self.push(pid, index == 0, None, chunk);
        }
    }

    /// Like [`Self::pes`] with the given payload bytes.
    pub fn pes_bytes(
        &mut self,
        pid: u16,
        stream_id: u8,
        pts: u64,
        payload: &[u8],
        exact_length: bool,
    ) {
        let bytes = pes_bytes(stream_id, pts, payload, exact_length);
        for (index, chunk) in bytes.chunks(PAYLOAD).enumerate() {
            self.push(pid, index == 0, None, chunk);
        }
    }

    /// Like [`Self::pes`] with an exact `PES_packet_length`, but only the
    /// first `first_packets` packets are written now; the rest are returned
    /// for the caller to write later.
    pub fn pes_split(
        &mut self,
        pid: u16,
        stream_id: u8,
        pts: u64,
        payload: &[u8],
        first_packets: usize,
    ) -> Vec<Vec<u8>> {
        self.pes_split_length(pid, stream_id, pts, payload, first_packets, true)
    }

    /// [`Self::pes_split`] with `PES_packet_length = 0` when `exact_length`
    /// is false.
    pub fn pes_split_length(
        &mut self,
        pid: u16,
        stream_id: u8,
        pts: u64,
        payload: &[u8],
        first_packets: usize,
        exact_length: bool,
    ) -> Vec<Vec<u8>> {
        let bytes = pes_bytes(stream_id, pts, payload, exact_length);
        let chunks: Vec<Vec<u8>> = bytes.chunks(PAYLOAD).map(<[u8]>::to_vec).collect();
        for (index, chunk) in chunks.iter().take(first_packets).enumerate() {
            self.push(pid, index == 0, None, chunk);
        }
        chunks.into_iter().skip(first_packets).collect()
    }

    /// Write continuation packets returned by [`Self::pes_split`].
    pub fn continuation(&mut self, pid: u16, chunks: &[Vec<u8>]) {
        for chunk in chunks {
            self.push(pid, false, None, chunk);
        }
    }
}

fn pes_bytes(stream_id: u8, pts: u64, payload: &[u8], exact_length: bool) -> Vec<u8> {
    let length = if exact_length { 8 + payload.len() } else { 0 };
    let mut bytes = vec![
        0x00,
        0x00,
        0x01,
        stream_id,
        (length >> 8) as u8,
        length as u8,
        0x80,
        0x80,
        0x05,
        0x21 | (((pts >> 30) as u8 & 0x07) << 1),
        (pts >> 22) as u8,
        (((pts >> 15) as u8) << 1) | 1,
        (pts >> 7) as u8,
        ((pts as u8) << 1) | 1,
    ];
    bytes.extend_from_slice(payload);
    bytes
}

fn serialized<T: Serialize>(value: &T) -> Vec<u8> {
    let mut bytes = vec![0u8; value.serialized_len()];
    value
        .serialize_into(&mut bytes)
        .unwrap_or_else(|_| panic!("serialize section"));
    bytes
}

/// `count` MPEG-1 Layer II frames, 192 kbit/s at 48 kHz: header
/// `FF FD A4 00` (ISO/IEC 11172-3 §2.4.1.3), 144 x 192 000 / 48 000 = 576
/// bytes and 1152 samples (24 ms) each.
pub fn mp2_frames(count: usize) -> Vec<u8> {
    let mut frame = vec![0x00; 576];
    frame[..4].copy_from_slice(&[0xFF, 0xFD, 0xA4, 0x00]);
    frame.repeat(count)
}

/// One E-AC-3 syncframe of `frmsiz + 1` 16-bit words (ETSI TS 102 366
/// §E.1.2.2): 48 kHz, six audio blocks (1536 samples, 32 ms), 2/0, bsid 16,
/// zero-padded. `strmtyp` 1 is a dependent substream.
pub fn eac3_frame(strmtyp: u64, frmsiz: u64) -> Vec<u8> {
    let mut w = test_fixtures::bits::BitWriter::new();
    w.u(16, 0x0B77);
    w.u(2, strmtyp);
    w.u(3, 0);
    w.u(11, frmsiz);
    w.u(2, 0);
    w.u(2, 3);
    w.u(3, 2);
    w.u(1, 0);
    w.u(5, 16);
    w.u(5, 31);
    w.u(1, 0);
    if strmtyp == 1 {
        w.u(1, 0);
    }
    w.u(1, 0);
    w.u(1, 0);
    w.align_zero();
    let mut frame = w.finish();
    frame.resize((frmsiz as usize + 1) * 2, 0);
    frame
}
