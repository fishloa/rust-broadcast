//! Drives [`crate::tstd_model::Tstd`] from transport packets for one program.
//!
//! H.222.0 §2.4.2.3 (`private/specs-verified/itu/h222/h222-0-2023-08-2.4.2-tstd.md`):
//! the T-STD decodes one program at a time and times every byte on that
//! program's clock. Byte `i` arrives at `t(i) = PCR(i'') / 27 MHz + (i - i'')
//! / transport_rate` (equation 2-4). Equation 2-5 takes the rate from the
//! *next* PCR; a sans-IO monitor cannot look ahead, so the rate between the
//! two most recent PCRs is used, which §2.4.2.3 itself prescribes across a
//! time-base discontinuity and which is exact for a constant-rate interval.
//! Packets before the second PCR of the program are not timed and not fed.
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
use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_EXT_MODULUS, PTS_SPACE, pcr_signed_distance};
use broadcast_core::units::NANOS_PER_SEC;
use dvb_si::descriptors::any::AnyDescriptor;
use dvb_si::descriptors::mpeg2_extension::Mpeg2ExtensionBody;
use dvb_si::tables::pmt::{PmtSection, StreamType};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{ScramblingControl, TsPacket};

use crate::tstd_model::{
    AccessUnit, AudioCoding, Event, LevelValues, StreamConfig, Tstd, Unmodelled, VideoCoding,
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
/// Bytes of a PES packet up to and including `PES_packet_length`
/// (H.222.0 Table 2-21); the length counts the bytes after them.
const PES_LENGTH_FIELD_END: u64 = 6;

/// The program's system time clock, reconstructed from its PCRs.
#[derive(Debug, Clone, Default)]
struct StcClock {
    last_raw: Option<u64>,
    last_stc: i64,
    last_index: u64,
    rate: Option<(u64, u64)>,
}

impl StcClock {
    /// Model time of byte `index`, once two PCRs have given a rate.
    fn time_of(&self, index: u64) -> Option<i64> {
        let (bytes, ticks) = self.rate?;
        self.last_raw?;
        let since = i128::from(index) - i128::from(self.last_index);
        let offset = since * i128::from(ticks) / i128::from(bytes.max(1));
        i64::try_from(i128::from(self.last_stc) + offset).ok()
    }

    fn on_pcr(&mut self, clock: Clock27, index: u64, discontinuity: bool, step_limit: Duration) {
        let raw = clock.ticks();
        let Some(previous) = self.last_raw else {
            self.last_raw = Some(raw);
            self.last_stc = i64::try_from(raw).unwrap_or(i64::MAX);
            self.last_index = index;
            return;
        };
        let delta = pcr_signed_distance(previous, raw);
        let jumped = Clock27::from_27mhz(previous)
            .is_ok_and(|from| mpeg_ts::pcr::pcr_step_exceeds(from, clock, step_limit));
        let bytes = index.saturating_sub(self.last_index);
        if discontinuity || jumped || delta <= 0 || bytes == 0 {
            if let Some(continued) = self.time_of(index) {
                self.last_stc = continued;
            }
        } else {
            self.rate = Some((bytes, delta.unsigned_abs()));
            self.last_stc = self.last_stc.saturating_add(delta);
        }
        self.last_raw = Some(raw);
        self.last_index = index;
    }

    /// Transport rate in byte/s between the two most recent PCRs.
    fn byte_rate(&self) -> Option<u64> {
        let (bytes, ticks) = self.rate?;
        let rate = u128::from(bytes) * u128::from(SYSTEM_CLOCK_HZ) / u128::from(ticks.max(1));
        u64::try_from(rate).ok()
    }

    /// Model time of a 90 kHz PTS/DTS, carried to the nearest unwrapped value
    /// of the current time base.
    fn time_of_pts(&self, ticks: u64) -> Option<i64> {
        let raw = self.last_raw?;
        let reference = i64::try_from(raw / PCR_EXT_MODULUS).ok()?;
        let near = PTS_SPACE.extend_near(reference, ticks)?;
        let base_offset = self.last_stc - i64::try_from(raw).ok()?;
        near.checked_mul(i64::try_from(PCR_EXT_MODULUS).ok()?)?
            .checked_add(base_offset)
    }
}

fn to_duration(ticks27: i64) -> Duration {
    let ticks = u128::try_from(ticks27).unwrap_or(0);
    let ns = ticks * u128::from(NANOS_PER_SEC) / u128::from(SYSTEM_CLOCK_HZ);
    Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone, Copy)]
struct EsDrive {
    started: bool,
}

/// One program's T-STD, fed packet by packet.
#[derive(Debug, Clone)]
pub(crate) struct MainTstdDriver {
    wanted: Option<u16>,
    program: Option<(Pid, u16)>,
    pcr_pid: Option<Pid>,
    clock: StcClock,
    model: Tstd,
    streams: BTreeMap<Pid, EsDrive>,
    byte_index: u64,
}

impl MainTstdDriver {
    pub(crate) fn new(wanted: Option<u16>) -> Self {
        Self {
            wanted,
            program: None,
            pcr_pid: None,
            clock: StcClock::default(),
            model: Tstd::new(0, Duration::ZERO),
            streams: BTreeMap::new(),
            byte_index: 0,
        }
    }

    pub(crate) const fn model(&self) -> &Tstd {
        &self.model
    }

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        self.model.take_events()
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
        }
        let now = self
            .clock
            .time_of(self.byte_index)
            .map_or(Duration::ZERO, to_duration);
        let mut listed = Vec::new();
        for stream in &pmt.streams {
            let Some(config) = stream_config(stream, levels) else {
                continue;
            };
            let pid = config.pid;
            listed.push(pid);
            if self.model.stream_config(pid) != Some(&config) {
                self.model.add_stream(config, now);
                self.streams.insert(pid, EsDrive { started: false });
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

    /// One parsed transport packet of `length` bytes.
    pub(crate) fn on_packet(
        &mut self,
        packet: &TsPacket<'_>,
        length: usize,
        duplicate: bool,
        step_limit: Duration,
    ) {
        let start = self.byte_index;
        self.byte_index = start.saturating_add(length as u64);
        let pid = packet.header.pid;
        if Some(pid) == self.pcr_pid
            && let Some(Ok(af)) = packet.adaptation_field()
            && let Some(pcr) = af.pcr
            && let Ok(clock) = pcr.to_clock27()
        {
            self.clock.on_pcr(
                clock,
                start + PCR_BASE_LAST_BYTE,
                af.discontinuity_indicator,
                step_limit,
            );
        }
        if let Some(rate) = self.clock.byte_rate() {
            self.model.set_transport_rate(rate);
        }
        let Some(arrived) = self.clock.time_of(self.byte_index.saturating_sub(1)) else {
            return;
        };
        let at = to_duration(arrived);
        self.model.advance_to(at);
        if duplicate {
            return;
        }
        let Some(payload) = packet.payload else {
            return;
        };
        let is_system = pid.value() <= PID_SYSTEM_MAX
            || self.program.is_some_and(|(pmt_pid, _)| pmt_pid == pid);
        if is_system {
            self.model.feed_system(payload.len() as u64, at);
            return;
        }
        let Some(drive) = self.streams.get_mut(&pid) else {
            return;
        };
        if !packet.header.pusi {
            if drive.started {
                self.model.feed_es(pid, payload.len() as u64, at);
            }
            return;
        }
        drive.started = true;
        if packet.header.scrambling != ScramblingControl::NotScrambled {
            self.model.mark_unmodelled(pid, Unmodelled::Scrambled);
            return;
        }
        let (unit, payload_here) = self.access_unit(payload);
        self.model.begin_access_unit(pid, unit, at);
        self.model.feed_es(pid, payload_here, at);
    }

    /// The access unit a PES packet starting in `payload` opens, and how many
    /// of its payload bytes this packet carries.
    fn access_unit(&self, payload: &[u8]) -> (AccessUnit, u64) {
        let untimed = (AccessUnit::new(None, payload.len() as u64), 0);
        let Ok((pes, truncation)) = mpeg_pes::PesPacket::parse_unit(payload) else {
            return untimed;
        };
        let Some(header) = pes.header.as_ref() else {
            return untimed;
        };
        let header_len = pes
            .payload
            .as_ptr()
            .addr()
            .saturating_sub(payload.as_ptr().addr()) as u64;
        let ticks = header
            .dts
            .map(|dts| dts.ticks())
            .or_else(|| header.pts.map(|pts| pts.ticks()));
        let decode_at = ticks
            .and_then(|ticks| self.clock.time_of_pts(ticks))
            .map(to_duration);
        let mut unit = AccessUnit::new(decode_at, header_len);
        if pes.length == mpeg_pes::PesLength::Exact {
            let declared = truncation.map_or(
                header_len - PES_LENGTH_FIELD_END + pes.payload.len() as u64,
                |cut| cut.declared as u64,
            );
            unit =
                unit.with_payload_bytes(declared.saturating_sub(header_len - PES_LENGTH_FIELD_END));
        }
        if header.dsm_trick_mode.is_some() {
            unit = unit.with_trick_mode();
        }
        (unit, pes.payload.len() as u64)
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
