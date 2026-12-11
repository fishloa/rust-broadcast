//! Drives [`crate::tstd_model::Tstd`] from transport packets for one program.
//!
//! H.222.0 §2.4.2.3 (`private/specs-verified/itu/h222/h222-0-2023-08-2.4.2-tstd.md`):
//! the T-STD decodes one program at a time and times every byte on that
//! program's clock. Byte `i` arrives at `t(i) = PCR(i'') / 27 MHz + (i - i'')
//! / transport_rate(i)` (equation 2-4), the rate taken from the PCRs before
//! and after the byte (equation 2-5); the program's packets are therefore
//! held until the next PCR arrives. Packets before the first PCR of the
//! program are not timed and not fed.
//!
//! Each PES header is read with `mpeg-pes`; its DTS (or PTS) is carried onto
//! the program's clock wrap-safely (`broadcast_common::clock33::PTS_SPACE`)
//! and becomes the access unit's `tdn(j)`. A time-base discontinuity (a
//! flagged `discontinuity_indicator`, or a PCR step beyond the monitor's
//! indicator 2.3b limit) keeps the model's timeline continuous: bytes up to
//! the new PCR are timed at the old rate and the new time base continues from
//! there.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_EXT_MODULUS, PTS_SPACE, pcr_signed_distance};
use broadcast_core::units::NANOS_PER_SEC;
use dvb_si::descriptors::any::AnyDescriptor;
use dvb_si::descriptors::mpeg2_extension::Mpeg2ExtensionBody;
use dvb_si::tables::pmt::{PmtSection, StreamType};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{ScramblingControl, TsPacket};

use broadcast_bitstream::ac3_syncframe::{
    AC3_SYNCWORD_WIRE_BYTES, EAC3_STRMTYP_DEPENDENT, Ec3SyncframeInfo, SAMPLES_PER_AUDIO_BLOCK,
};
use broadcast_bitstream::dts_core::{DTS_CORE_SYNC_WORD, DtsCoreFrameInfo};
use broadcast_bitstream::mpeg_audio::MpegAudioFrameHeader;

use crate::tstd_model::{
    AccessUnit, AudioCoding, Event, LevelValues, StreamConfig, StreamKind, Tstd, Unmodelled,
    VideoCoding,
};

/// Highest PID whose packets enter TBsys without a PMT lookup: PAT, CAT,
/// TSDT and IPMP CIT (H.222.0 §2.4.2.4).
const PID_SYSTEM_MAX: u16 = 0x0003;
/// The 27 MHz system clock (H.222.0 §2.4.2.2).
const SYSTEM_CLOCK_HZ: u64 = broadcast_common::clock33::PCR_HZ;
/// Byte offset, from the sync byte, of the byte holding the last bit of
/// `program_clock_reference_base`: header (4), `adaptation_field_length`
/// (1), flags (1), then the 33-bit base in bytes 6..=10 (H.222.0 Table 2-6).
const PCR_BASE_LAST_BYTE: u64 = 10;
/// Bytes held back to read an audio frame header split across packets; every
/// header the frame parsers read fits well inside it.
const FRAME_HEADER_WINDOW: usize = 64;
/// `frmsiz` counts 16-bit words (ETSI TS 102 366 §E.1.3.1.3).
const AC3_BYTES_PER_WORD: u64 = 2;
/// Bytes of a PES packet up to and including `PES_packet_length`
/// (H.222.0 Table 2-21); the length counts the bytes after them.
const PES_LENGTH_FIELD_END: u64 = 6;

/// The last PCR of the program: its 27 MHz value, its place on the model's
/// continuous timeline, and the index of the byte that carried it.
#[derive(Debug, Clone, Copy)]
struct PcrMark {
    raw: u64,
    stc: i64,
    index: u64,
}

/// Bytes and 27 MHz ticks between two PCRs: the transport rate of
/// equation 2-5.
#[derive(Debug, Clone, Copy)]
struct Rate {
    bytes: u64,
    ticks: u64,
}

impl Rate {
    fn bytes_per_sec(self) -> u64 {
        let rate =
            u128::from(self.bytes) * u128::from(SYSTEM_CLOCK_HZ) / u128::from(self.ticks.max(1));
        u64::try_from(rate).unwrap_or(u64::MAX)
    }
}

/// The program's system time clock, reconstructed from its PCRs.
#[derive(Debug, Clone, Default)]
struct StcClock {
    mark: Option<PcrMark>,
    rate: Option<Rate>,
}

impl StcClock {
    /// Equation 2-4: the timeline value of byte `index` at `rate`.
    fn time_with(&self, rate: Rate, index: u64) -> Option<i64> {
        let mark = self.mark?;
        let since = i128::from(index) - i128::from(mark.index);
        let offset = since * i128::from(rate.ticks) / i128::from(rate.bytes.max(1));
        i64::try_from(i128::from(mark.stc) + offset).ok()
    }

    /// A PCR of the program at byte `index`. Returns the rate that times the
    /// bytes since the previous PCR: equation 2-5 from the two PCRs, or, after
    /// a time-base discontinuity, the rate of the old time base (§2.4.2.3).
    fn on_pcr(
        &mut self,
        clock: Clock27,
        index: u64,
        discontinuity: bool,
        step_limit: Duration,
    ) -> Option<Rate> {
        let raw = clock.ticks();
        let Some(mark) = self.mark else {
            self.mark = Some(PcrMark {
                raw,
                stc: i64::try_from(raw).unwrap_or(i64::MAX),
                index,
            });
            return None;
        };
        let delta = pcr_signed_distance(mark.raw, raw);
        let jumped = Clock27::from_27mhz(mark.raw)
            .is_ok_and(|from| mpeg_ts::pcr::pcr_step_exceeds(from, clock, step_limit));
        let bytes = index.saturating_sub(mark.index);
        let continuous = !discontinuity && !jumped && delta > 0 && bytes > 0;
        let used = if continuous {
            let exact = Rate {
                bytes,
                ticks: delta.unsigned_abs(),
            };
            self.rate = Some(exact);
            Some(exact)
        } else {
            self.rate
        };
        let stc = if continuous {
            Some(mark.stc.saturating_add(delta))
        } else {
            used.and_then(|rate| self.time_with(rate, index))
        };
        self.mark = Some(PcrMark {
            raw,
            stc: stc.unwrap_or(mark.stc),
            index,
        });
        used
    }

    /// Timeline value of a 90 kHz PTS/DTS on the current time base, carried
    /// to the unwrapped value nearest the last PCR.
    fn time_of_pts(&self, ticks: u64) -> Option<i64> {
        let mark = self.mark?;
        let reference = i64::try_from(mark.raw / PCR_EXT_MODULUS).ok()?;
        let near = PTS_SPACE.extend_near(reference, ticks)?;
        let base_offset = mark.stc - i64::try_from(mark.raw).ok()?;
        near.checked_mul(i64::try_from(PCR_EXT_MODULUS).ok()?)?
            .checked_add(base_offset)
    }
}

fn to_duration(ticks27: i64) -> Duration {
    let ticks = u128::try_from(ticks27).unwrap_or(0);
    let ns = ticks * u128::from(NANOS_PER_SEC) / u128::from(SYSTEM_CLOCK_HZ);
    Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

/// How the monitor's continuity check classed a packet (H.222.0 §2.4.3.3).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Delivery {
    /// A legal duplicate: not delivered to the buffers (§2.4.2.4).
    pub(crate) duplicate: bool,
    /// One or more packets before it were lost.
    pub(crate) lost: bool,
}

#[derive(Debug, Clone)]
struct EsDrive {
    started: bool,
    frames: Option<AudioFrames>,
}

impl EsDrive {
    fn new(config: &StreamConfig) -> Self {
        let frames = match config.kind {
            StreamKind::Audio(
                coding @ (AudioCoding::MpegAudio | AudioCoding::DvbAc3 | AudioCoding::DvbDts),
            ) => Some(AudioFrames {
                coding,
                stash: Vec::new(),
                pes_header: 0,
                next_time: None,
                last_time: None,
                lost_sync: false,
                trick_mode: false,
                remaining: 0,
            }),
            _ => None,
        };
        Self {
            started: false,
            frames,
        }
    }
}

/// Splits an audio stream into its access units, the coded frames
/// (H.222.0 §2.4.2.4: decoding times of access units without a PTS are
/// derived from the elementary stream), each frame header read with
/// `broadcast-bitstream`.
#[derive(Debug, Clone)]
struct AudioFrames {
    coding: AudioCoding,
    stash: Vec<u8>,
    pes_header: u64,
    next_time: Option<Duration>,
    last_time: Option<Duration>,
    trick_mode: bool,
    remaining: u64,
    lost_sync: bool,
}

/// Frame length in bytes and duration of the audio frame at the start of
/// `data`, the duration `None` for a frame that belongs to the access unit
/// before it (an E-AC-3 dependent or additional independent substream,
/// ETSI TS 102 366 §E.1.3.1.1); `Ok(None)` when more bytes are needed to read
/// its header.
fn audio_frame(coding: AudioCoding, data: &[u8]) -> Result<Option<(u64, Option<Duration>)>, ()> {
    let parsed = match coding {
        AudioCoding::MpegAudio => MpegAudioFrameHeader::parse(data)
            .map(|header| {
                (
                    header.frame_length() as u64,
                    header.samples_per_frame(),
                    header.sample_rate(),
                )
            })
            .map_err(drop),
        AudioCoding::DvbAc3 if !data.starts_with(&AC3_SYNCWORD_WIRE_BYTES) => Err(()),
        AudioCoding::DvbDts if !data.starts_with(&DTS_CORE_SYNC_WORD.to_be_bytes()) => Err(()),
        AudioCoding::DvbAc3 => Ec3SyncframeInfo::parse_at(data, 0)
            .map(|frame| {
                let samples =
                    if frame.strmtyp() == EAC3_STRMTYP_DEPENDENT || frame.substreamid() != 0 {
                        0
                    } else {
                        u32::from(frame.numblks()) * SAMPLES_PER_AUDIO_BLOCK
                    };
                (
                    (u64::from(frame.frmsiz()) + 1) * AC3_BYTES_PER_WORD,
                    samples,
                    frame.sample_rate(),
                )
            })
            .map_err(drop),
        AudioCoding::DvbDts => DtsCoreFrameInfo::parse_at(data, 0)
            .map(|frame| {
                (
                    frame.frame_size() as u64,
                    frame.samples_per_frame(),
                    frame.sample_rate(),
                )
            })
            .map_err(drop),
        _ => Err(()),
    };
    match parsed {
        Ok((length, samples, rate)) if length > 0 && rate > 0 => {
            let ns = u64::from(samples) * NANOS_PER_SEC / u64::from(rate);
            Ok(Some((
                length,
                (samples > 0).then_some(Duration::from_nanos(ns)),
            )))
        }
        Err(()) if data.len() < FRAME_HEADER_WINDOW => Ok(None),
        _ => Err(()),
    }
}

/// A packet of the program held until the next PCR fixes its arrival time.
#[derive(Debug, Clone)]
struct Held {
    end: u64,
    pid: Pid,
    caller_at: Duration,
    lost: bool,
    content: HeldContent,
}

#[derive(Debug, Clone)]
enum HeldContent {
    System(u64),
    Payload { bytes: u64 },
    Start { scrambled: bool, payload: Vec<u8> },
    Audio(Vec<u8>),
}

/// One program's T-STD, fed packet by packet.
///
/// Equation 2-5 needs the PCR that follows a byte, so the program's packets
/// are held until the next PCR of the program arrives and are then fed at
/// their exact arrival times. When no PCR arrives within the monitor's
/// indicator 2.3b limit of caller time, the held packets are timed at the
/// last known rate instead, so the hold stays bounded by the caller's limit.
#[derive(Debug, Clone)]
pub(crate) struct MainTstdDriver {
    wanted: Option<u16>,
    program: Option<(Pid, u16)>,
    pcr_pid: Option<Pid>,
    clock: StcClock,
    model: Tstd,
    streams: BTreeMap<Pid, EsDrive>,
    held: Vec<Held>,
    max_held: NonZeroUsize,
    hold_reported: bool,
    events: Vec<Event>,
    byte_index: u64,
    last_time: Duration,
}

impl MainTstdDriver {
    pub(crate) fn new(wanted: Option<u16>, max_held: NonZeroUsize) -> Self {
        Self {
            wanted,
            program: None,
            pcr_pid: None,
            clock: StcClock::default(),
            model: Tstd::new(0, Duration::ZERO),
            streams: BTreeMap::new(),
            held: Vec::new(),
            max_held,
            hold_reported: false,
            events: Vec::new(),
            byte_index: 0,
            last_time: Duration::ZERO,
        }
    }

    pub(crate) const fn model(&self) -> &Tstd {
        &self.model
    }

    #[cfg(test)]
    pub(crate) fn held_len(&self) -> usize {
        self.held.len()
    }

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        let mut events = core::mem::take(&mut self.events);
        events.extend(self.model.take_events());
        events
    }

    /// A CRC-valid PMT section from `pmt_pid`.
    pub(crate) fn on_pmt(&mut self, pmt_pid: Pid, pmt: &PmtSection<'_>, levels: LevelValues) {
        let number = pmt.program_number;
        match self.program {
            None if self.wanted.is_none_or(|wanted| wanted == number) => {
                self.program = Some((pmt_pid, number));
            }
            Some(selected) if selected == (pmt_pid, number) => {}
            _ => return,
        }
        if self.pcr_pid != Some(pmt.pcr_pid) {
            self.pcr_pid = Some(pmt.pcr_pid);
            self.clock = StcClock::default();
            self.held.clear();
        }
        let mut listed = Vec::new();
        for stream in &pmt.streams {
            let Some(config) = stream_config(stream, levels) else {
                continue;
            };
            let pid = config.pid;
            listed.push(pid);
            if self.model.stream_config(pid) != Some(&config) {
                self.streams.insert(pid, EsDrive::new(&config));
                self.model.add_stream(config, self.last_time);
            }
        }
        let stale: Vec<Pid> = self
            .model
            .stream_pids()
            .filter(|pid| !listed.contains(pid))
            .collect();
        for pid in stale {
            self.model.remove_stream(pid);
            self.streams.remove(&pid);
        }
    }

    /// One parsed transport packet of `length` bytes, at caller time
    /// `caller_at`.
    pub(crate) fn on_packet(
        &mut self,
        packet: &TsPacket<'_>,
        length: usize,
        delivery: Delivery,
        step_limit: Duration,
        caller_at: Duration,
    ) {
        let start = self.byte_index;
        self.byte_index = start.saturating_add(length as u64);
        let pid = packet.header.pid;
        if Some(pid) == self.pcr_pid
            && let Some(Ok(af)) = packet.adaptation_field()
            && let Some(pcr) = af.pcr
            && let Ok(clock) = pcr.to_clock27()
        {
            let index = start + PCR_BASE_LAST_BYTE;
            let previous = self.clock.clone();
            match self
                .clock
                .on_pcr(clock, index, af.discontinuity_indicator, step_limit)
            {
                Some(rate) => {
                    self.hold_reported = false;
                    self.release(&previous, rate, Some(index));
                }
                None => self.held.clear(),
            }
        }
        if self.clock.mark.is_some()
            && !delivery.duplicate
            && let Some(content) = self.content(packet)
        {
            self.held.push(Held {
                end: self.byte_index.saturating_sub(1),
                pid,
                caller_at,
                lost: delivery.lost,
                content,
            });
        }
        let over_count = self.held.len() > self.max_held.get();
        let over_time = self
            .held
            .first()
            .is_some_and(|first| caller_at.saturating_sub(first.caller_at) > step_limit);
        if over_count || over_time {
            self.overrun(over_count);
        }
    }

    /// The hold outgrew the caller's bound (`by_count`) or the 2.3b limit of
    /// caller time: time the held packets at the last PCR rate, or drop them
    /// when the program has given no rate.
    fn overrun(&mut self, by_count: bool) {
        let packets = self.held.len() as u64;
        let timed = self.clock.rate.is_some();
        if by_count && !core::mem::replace(&mut self.hold_reported, true) {
            self.events.push(Event::HoldLimit {
                pid: self.pcr_pid.unwrap_or(Pid::from_const(0)),
                packets,
                timed,
            });
        }
        if let Some(rate) = self.clock.rate {
            let clock = self.clock.clone();
            self.release(&clock, rate, None);
            return;
        }
        for held in core::mem::take(&mut self.held) {
            if let Some(drive) = self.streams.get_mut(&held.pid) {
                self.model.mark_damaged(held.pid);
                drive.started = false;
                if let Some(frames) = drive.frames.as_mut() {
                    frames.resync();
                }
            }
        }
    }

    /// What of `packet` the model needs, or `None` when it is outside the
    /// program.
    fn content(&self, packet: &TsPacket<'_>) -> Option<HeldContent> {
        let pid = packet.header.pid;
        let payload = packet.payload?;
        let is_system = pid.value() <= PID_SYSTEM_MAX
            || self.program.is_some_and(|(pmt_pid, _)| pmt_pid == pid);
        if is_system {
            return Some(HeldContent::System(payload.len() as u64));
        }
        let drive = self.streams.get(&pid)?;
        Some(if packet.header.pusi {
            HeldContent::Start {
                scrambled: packet.header.scrambling != ScramblingControl::NotScrambled,
                payload: payload.to_vec(),
            }
        } else if drive.frames.is_some() {
            HeldContent::Audio(payload.to_vec())
        } else {
            HeldContent::Payload {
                bytes: payload.len() as u64,
            }
        })
    }

    /// Feed every held packet at its arrival time on `clock` at `rate`, then
    /// bring the model to the PCR byte `until`.
    fn release(&mut self, clock: &StcClock, rate: Rate, until: Option<u64>) {
        self.model.set_transport_rate(rate.bytes_per_sec());
        for held in core::mem::take(&mut self.held) {
            let Some(at) = clock.time_with(rate, held.end).map(to_duration) else {
                continue;
            };
            self.last_time = self.last_time.max(at);
            self.model.advance_to(at);
            self.deliver(clock, held, at);
        }
        if let Some(at) = until.and_then(|index| clock.time_with(rate, index)) {
            let at = to_duration(at);
            self.last_time = self.last_time.max(at);
            self.model.advance_to(at);
        }
    }

    fn deliver(&mut self, clock: &StcClock, held: Held, at: Duration) {
        let pid = held.pid;
        if let HeldContent::System(bytes) = held.content {
            self.model.feed_system(bytes, at);
            return;
        }
        let Some(drive) = self.streams.get_mut(&pid) else {
            return;
        };
        if held.lost {
            self.model.mark_damaged(pid);
            if let Some(frames) = drive.frames.as_mut() {
                frames.resync();
                drive.started = false;
            }
        }
        match held.content {
            HeldContent::System(_) => {}
            HeldContent::Payload { bytes } => {
                if drive.started {
                    self.model.feed_es(pid, bytes, at);
                }
            }
            HeldContent::Audio(payload) => {
                if drive.started
                    && let Some(frames) = drive.frames.as_mut()
                {
                    frames.feed(&mut self.model, pid, &payload, at);
                }
            }
            HeldContent::Start { scrambled, payload } => {
                drive.started = true;
                if scrambled {
                    self.model.mark_unmodelled(pid, Unmodelled::Scrambled);
                    return;
                }
                let Some((unit, header_len)) = access_unit(clock, &payload) else {
                    match drive.frames.as_mut() {
                        Some(frames) => {
                            frames.resync();
                            drive.started = false;
                            self.model.mark_damaged(pid);
                            self.model
                                .note_unmodelled(pid, Unmodelled::UntimedAccessUnit);
                        }
                        None => {
                            self.model
                                .begin_access_unit(pid, AccessUnit::new(None, 0), at);
                            self.model.feed_es(pid, payload.len() as u64, at);
                        }
                    }
                    return;
                };
                let rest = payload.get(header_len..).unwrap_or_default();
                match drive.frames.as_mut() {
                    Some(frames) => {
                        frames.lost_sync = false;
                        frames.pes_header += unit.header_bytes;
                        frames.trick_mode |= unit.trick_mode;
                        if let Some(decode_at) = unit.decode_at {
                            frames.next_time = Some(decode_at);
                        }
                        frames.feed(&mut self.model, pid, rest, at);
                    }
                    None => {
                        self.model.begin_access_unit(pid, unit, at);
                        self.model.feed_es(pid, rest.len() as u64, at);
                    }
                }
            }
        }
    }
}

/// The access unit a PES packet starting in `payload` opens and the length of
/// its PES header, or `None` when the header cannot be read.
fn access_unit(clock: &StcClock, payload: &[u8]) -> Option<(AccessUnit, usize)> {
    let (pes, truncation) = mpeg_pes::PesPacket::parse_unit(payload).ok()?;
    let header = pes.header.as_ref()?;
    let header_len = pes
        .payload
        .as_ptr()
        .addr()
        .saturating_sub(payload.as_ptr().addr());
    let header_bytes = header_len as u64;
    let ticks = header
        .dts
        .map(|dts| dts.ticks())
        .or_else(|| header.pts.map(|pts| pts.ticks()));
    let decode_at = ticks
        .and_then(|ticks| clock.time_of_pts(ticks))
        .map(to_duration);
    let mut unit = AccessUnit::new(decode_at, header_bytes);
    if pes.length == mpeg_pes::PesLength::Exact {
        let after_length = header_bytes - PES_LENGTH_FIELD_END;
        let declared = truncation.map_or(after_length + pes.payload.len() as u64, |cut| {
            cut.declared as u64
        });
        unit = unit.with_payload_bytes(declared.saturating_sub(after_length));
    }
    if header.dsm_trick_mode.is_some() {
        unit = unit.with_trick_mode();
    }
    Some((unit, header_len))
}

impl AudioFrames {
    /// Drop the partial frame after a loss; the next PES packet restarts it.
    fn resync(&mut self) {
        self.stash.clear();
        self.pes_header = 0;
        self.trick_mode = false;
        self.remaining = 0;
    }

    /// Feed PES payload bytes, opening one access unit per coded frame.
    fn feed(&mut self, model: &mut Tstd, pid: Pid, data: &[u8], at: Duration) {
        if self.lost_sync {
            return;
        }
        let mut bytes = core::mem::take(&mut self.stash);
        bytes.extend_from_slice(data);
        let mut pos = 0;
        while pos < bytes.len() {
            if self.remaining > 0 {
                let take = self.remaining.min((bytes.len() - pos) as u64);
                model.feed_es(pid, take, at);
                self.remaining -= take;
                pos += take as usize;
                continue;
            }
            match audio_frame(self.coding, &bytes[pos..]) {
                Ok(Some((length, duration))) => {
                    let start = match duration {
                        Some(_) => self.next_time,
                        None => self.last_time.or(self.next_time),
                    };
                    let Some(decode_at) = start else {
                        model.note_unmodelled(pid, Unmodelled::UntimedAccessUnit);
                        self.resync();
                        self.lost_sync = true;
                        return;
                    };
                    let mut unit =
                        AccessUnit::new(Some(decode_at), core::mem::take(&mut self.pes_header))
                            .with_payload_bytes(length);
                    if core::mem::take(&mut self.trick_mode) {
                        unit = unit.with_trick_mode();
                    }
                    model.begin_access_unit(pid, unit, at);
                    if let Some(duration) = duration {
                        self.last_time = Some(decode_at);
                        self.next_time = Some(decode_at + duration);
                    }
                    self.remaining = length;
                }
                Ok(None) => {
                    self.stash = bytes.split_off(pos);
                    return;
                }
                Err(()) => {
                    model.mark_damaged(pid);
                    model.note_unmodelled(pid, Unmodelled::AudioFrameSync);
                    self.resync();
                    self.lost_sync = true;
                    return;
                }
            }
        }
    }
}

/// The model configuration of one PMT entry, or `None` for a stream outside
/// the main-buffer model (data, subtitles, teletext).
fn stream_config(
    stream: &dvb_si::tables::pmt::PmtStream<'_>,
    levels: LevelValues,
) -> Option<StreamConfig> {
    let pid = stream.elementary_pid;
    let descriptors = || stream.es_info.iter().flatten();
    let mut config = match stream.stream_type {
        StreamType::Mpeg2Video => StreamConfig::video(pid, VideoCoding::Mpeg2),
        StreamType::H264 => StreamConfig::video(pid, VideoCoding::Avc),
        StreamType::Hevc => StreamConfig::video(pid, VideoCoding::Hevc),
        StreamType::Vvc => StreamConfig::video(pid, VideoCoding::Vvc),
        StreamType::Mpeg1Audio | StreamType::Mpeg2Audio => {
            StreamConfig::audio(pid, AudioCoding::MpegAudio)
        }
        StreamType::AacAdts => StreamConfig::audio(pid, AudioCoding::Adts),
        StreamType::AacLatm | StreamType::Iso14496_3Audio => {
            StreamConfig::audio(pid, AudioCoding::Mpeg4Audio)
        }
        StreamType::PesPrivateData => {
            let coding = descriptors().find_map(|descriptor| match descriptor {
                AnyDescriptor::Ac3(_) | AnyDescriptor::EnhancedAc3(_) => Some(AudioCoding::DvbAc3),
                AnyDescriptor::Dts(_) => Some(AudioCoding::DvbDts),
                _ => None,
            })?;
            StreamConfig::audio(pid, coding)
        }
        _ => return None,
    };
    config = config.with_levels(levels);
    for descriptor in descriptors() {
        config = match descriptor {
            AnyDescriptor::Std(std) => config.with_std_descriptor(std.leak_valid_flag),
            AnyDescriptor::VideoStream(video) if video.still_picture_flag => {
                config.with_still_picture()
            }
            AnyDescriptor::AvcVideo(avc) if avc.avc_still_present => config.with_still_picture(),
            AnyDescriptor::HevcVideo(hevc) if hevc.hevc_still_present_flag => {
                config.with_still_picture()
            }
            AnyDescriptor::AvcTimingAndHrd(hrd) if hrd.hrd_management_valid_flag => {
                config.with_hrd_management()
            }
            AnyDescriptor::Mpeg2Extension(extension) => match &extension.body {
                Mpeg2ExtensionBody::HevcTimingAndHrd(hrd) if hrd.hrd_management_valid_flag => {
                    config.with_hrd_management()
                }
                Mpeg2ExtensionBody::VvcTimingAndHrd(hrd) if hrd.hrd_management_valid_flag => {
                    config.with_hrd_management()
                }
                _ => config,
            },
            _ => config,
        };
    }
    Some(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_common::clock33::{PCR_WRAP_27MHZ, WRAP_33BIT};

    // Two PCRs 1 ms either side of the 2^33 x 300 wrap, 3008 bytes apart
    // (24.064 Mbit/s): the timeline advances by 54 000 ticks, not backwards,
    // and a DTS on either side of the 33-bit wrap lands on the matching PCR.
    #[test]
    fn clock_and_decode_times_cross_the_wrap() {
        let before = PCR_WRAP_27MHZ - 27_000;
        let mut clock = StcClock::default();
        let first = Clock27::from_27mhz(before).expect("in range");
        let second = Clock27::from_27mhz(27_000).expect("in range");
        assert!(
            clock
                .on_pcr(first, 10, false, Duration::from_millis(100))
                .is_none()
        );
        let rate = clock
            .on_pcr(second, 3018, false, Duration::from_millis(100))
            .expect("continuous");
        assert_eq!((rate.bytes, rate.ticks), (3008, 54_000));
        let start = i64::try_from(before).expect("fits");
        assert_eq!(clock.mark.map(|mark| mark.stc), Some(start + 54_000));
        assert_eq!(clock.time_of_pts(90), Some(start + 54_000));
        assert_eq!(clock.time_of_pts(WRAP_33BIT - 90), Some(start));
        assert_eq!(clock.time_with(rate, 3018 + 1504), Some(start + 81_000));
    }
}
