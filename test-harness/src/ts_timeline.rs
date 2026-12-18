//! Seeded multi-timeline MPEG-2 TS streams and the transport-stream
//! invariants a muxer must keep across their breaks (#5022).
//!
//! [`stream`] builds, from one seed, a programme of 2 to 6 timelines joined by
//! full-stream `Discontinuity`s: forward and backward jumps, one below the
//! first origin, one of an hour or more, back-to-back breaks, optional video
//! stalls, an optional PCR PID change (video joining an audio-only start) and
//! optional untimed SCTE-35 cues. [`check`] reads a muxer's output back and
//! reports the first invariant it breaks.

use broadcast_common::clock33::{MARKED_FIELD_LEN, unpack_marked};
use broadcast_core::Parse;
use broadcast_core::ids::TrackId;
use dvb_si::tables::pmt;
use dvb_si::tables::pmt::PmtSection;
use transmux::ir::{DataCarriage, DataIdentity, Sample, TrackSpec};
use transmux::mux_stage::MuxInput;

const PKT: usize = 188;
const PMT_PID: u16 = 0x1000;
const CLOCK_27MHZ_PER_MS: u64 = 27_000;
const PCR_MAX_INTERVAL_MS: u64 = 100;
/// The spacing of the coarsest packet run the muxer may emit between two
/// PSI repetitions: one PCR fill interval (40 ms).
const PACKET_SLOT_MS: u64 = 40;
const VIDEO_FRAME_MS: i64 = 40;
const AAC_FRAME_SAMPLES: i64 = 1024;
const HOUR_MS: i64 = 3_600_000;
const SCTE35_STREAM_TYPE: u8 = 0x86;
const PRIVATE_PES_STREAM_TYPE: u8 = 0x06;
/// The loosest lead a PES decode time may have over the PCR at its byte
/// position: the T-STD delays no data more than one second (Rec. ITU-T
/// H.222.0 | ISO/IEC 13818-1 §2.4.2.7, and Annex D on the one-second skew it
/// allows between coded audio and video), so a DTS further ahead of the clock
/// than that, or behind it, is a broken buffer model. A loose bound, not a
/// T-STD simulation.
pub const MAX_DTS_LEAD_MS: u64 = 1_000;
/// The longest a video offset at a timeline start makes audio lead by.
const AUDIO_FIRST_MAX_MS: i64 = 30;

/// A deterministic xorshift64* generator: no dependency, the same stream for
/// the same seed everywhere.
pub struct Rng(u64);

impl Rng {
    /// A generator for `seed` (any value, zero included).
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `low..=high`.
    pub fn range(&mut self, low: i64, high: i64) -> i64 {
        let span = u64::try_from(high - low + 1).expect("a non-empty range");
        low + i64::try_from(self.next_u64() % span).expect("in range")
    }

    /// `true` with probability `percent` / 100.
    pub fn chance(&mut self, percent: u64) -> bool {
        self.next_u64() % 100 < percent
    }
}

/// The tracks a generated stream uses.
#[derive(Clone)]
pub struct Tracks {
    pub video: TrackSpec,
    pub audio: TrackSpec,
    pub cues: TrackSpec,
    /// A PES-carried private data track (`stream_type` 0x06).
    pub data: TrackSpec,
    /// The bytes of one SCTE-35 `splice_info_section`, built by the caller.
    pub cue: Vec<u8>,
}

impl Tracks {
    /// The video and audio of the committed `h264-aac.ts` capture, plus an
    /// SCTE-35 track carried in sections whose cues are `cue`.
    pub fn from_fixture(cue: Vec<u8>) -> Self {
        let media = crate::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
            .expect("demux h264-aac.ts");
        let pick = |video: bool| {
            media
                .tracks
                .iter()
                .find(|t| t.spec.config.is_video() == video)
                .expect("a track")
                .spec
                .clone()
        };
        let video = pick(true);
        let audio = pick(false);
        let cue_id = TrackId::new(video.track_id.value().max(audio.track_id.value()) + 1);
        let data = TrackSpec::new(
            TrackId::new(cue_id.value() + 1),
            crate::values::timescale(90_000),
            transmux::CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: PRIVATE_PES_STREAM_TYPE,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        );
        let cues = TrackSpec::new(
            cue_id,
            crate::values::timescale(90_000),
            transmux::CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: SCTE35_STREAM_TYPE,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Sections,
                },
            },
        );
        Self {
            video,
            audio,
            cues,
            data,
            cue,
        }
    }
}

/// What one seed generated.
pub struct Stream {
    /// The muxer input, in decode order.
    pub inputs: Vec<MuxInput>,
    /// Samples fed: each must arrive as one PES or one section.
    pub units: usize,
    /// Whether the video track joins after an audio-only start (the PCR
    /// moves to another PID).
    pub pcr_pid_change: bool,
    /// The timelines' first decode times, in milliseconds.
    pub bases_ms: Vec<i64>,
    /// Full-stream breaks with samples after them: one flagged PCR each.
    pub breaks: usize,
}

fn video_frame(dts: i64, duration: i64) -> Sample {
    Sample::new(
        vec![0, 0, 0, 2, 0x65, 0xAA],
        Some(dts),
        Some(dts),
        u32::try_from(duration).ok(),
        true,
    )
    .expect("valid video timing")
}

fn audio_frame(dts: i64) -> Sample {
    Sample::new(
        vec![0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C],
        Some(dts),
        Some(dts),
        u32::try_from(AAC_FRAME_SAMPLES).ok(),
        true,
    )
    .expect("valid audio timing")
}

fn cue(bytes: &[u8]) -> Sample {
    Sample::new(bytes.to_vec(), None, None, None, true).expect("an untimed cue")
}

fn data_sample(timed: Option<i64>) -> Sample {
    match timed {
        Some(dts) => Sample::new(vec![0xDA; 8], Some(dts), Some(dts), Some(1), true),
        None => Sample::new(vec![0xDB; 8], None, None, None, true),
    }
    .expect("valid data timing")
}

/// The stream for `seed`. `allow_pcr_pid_change` is off for a path that
/// fixes the track set before the first sample (a push egress).
///
/// Each timeline may start with audio ahead of video (an audio-first seam),
/// may have its video stalled for part or all of it, and may carry SCTE-35
/// cues and a private data track with timed and untimed samples.
pub fn stream(seed: u64, tracks: &Tracks, allow_pcr_pid_change: bool) -> Stream {
    let mut rng = Rng::new(seed);
    let timelines = usize::try_from(rng.range(2, 6)).expect("small");
    let cues = rng.chance(50);
    let data = rng.chance(40);
    let pcr_pid_change = allow_pcr_pid_change && rng.chance(30);
    let audio_rate = i64::from(tracks.audio.timescale.get());
    let video_rate = i64::from(tracks.video.timescale.get());
    let data_rate = i64::from(tracks.data.timescale.get());
    let mut inputs = vec![MuxInput::Track(Box::new(tracks.audio.clone()))];
    if !pcr_pid_change {
        inputs.push(MuxInput::Track(Box::new(tracks.video.clone())));
    }
    if cues {
        inputs.push(MuxInput::Track(Box::new(tracks.cues.clone())));
    }
    if data {
        inputs.push(MuxInput::Track(Box::new(tracks.data.clone())));
    }
    let first_base = rng.range(10_000, 100_000);
    let mut bases_ms = Vec::new();
    let mut units = 0;
    let mut previous_end = first_base;
    let mut video_announced = !pcr_pid_change;
    for timeline in 0..timelines {
        let base = match timeline {
            0 => first_base,
            1 => rng.range(0, first_base - 1),
            2 => previous_end + HOUR_MS + rng.range(0, HOUR_MS),
            _ if rng.chance(50) => previous_end + rng.range(1, 600_000),
            _ => rng.range(0, previous_end.max(1)),
        };
        if timeline > 0 {
            inputs.push(MuxInput::Discontinuity { track: None });
            if rng.chance(25) {
                inputs.push(MuxInput::Discontinuity { track: None });
            }
        }
        bases_ms.push(base);
        let length = rng.range(300, 1_500);
        let video_offset = if rng.chance(50) {
            rng.range(1, AUDIO_FIRST_MAX_MS)
        } else {
            0
        };
        let stall = if rng.chance(20) {
            Some((0, length + VIDEO_FRAME_MS))
        } else {
            rng.chance(40).then(|| {
                let from = rng.range(0, length / 2);
                (from, from + rng.range(200, 700))
            })
        };
        let joins_at = (pcr_pid_change && timeline == 0).then(|| rng.range(100, length / 2));
        if cues {
            inputs.push(MuxInput::Sample {
                track: tracks.cues.track_id,
                sample: cue(&tracks.cue),
            });
            units += 1;
        }
        let mut video_ms = video_offset;
        let mut audio_index = 0i64;
        loop {
            let audio_ms = audio_index * AAC_FRAME_SAMPLES * 1_000 / audio_rate;
            if video_ms >= length && audio_ms >= length {
                break;
            }
            if joins_at.is_some_and(|at| video_ms >= at) && !video_announced {
                inputs.push(MuxInput::Track(Box::new(tracks.video.clone())));
                video_announced = true;
            }
            let video_next = video_ms <= audio_ms && video_ms < length;
            let now_ms = if video_next || audio_ms >= length {
                let stalled = stall.is_some_and(|(from, to)| (from..to).contains(&video_ms));
                if video_announced && !stalled {
                    inputs.push(MuxInput::Sample {
                        track: tracks.video.track_id,
                        sample: video_frame(
                            (base + video_ms) * video_rate / 1_000,
                            VIDEO_FRAME_MS * video_rate / 1_000,
                        ),
                    });
                    units += 1;
                }
                video_ms += VIDEO_FRAME_MS;
                video_ms - VIDEO_FRAME_MS
            } else {
                let dts = base * audio_rate / 1_000 + audio_index * AAC_FRAME_SAMPLES;
                inputs.push(MuxInput::Sample {
                    track: tracks.audio.track_id,
                    sample: audio_frame(dts),
                });
                units += 1;
                audio_index += 1;
                audio_ms
            };
            if cues && rng.chance(2) {
                inputs.push(MuxInput::Sample {
                    track: tracks.cues.track_id,
                    sample: cue(&tracks.cue),
                });
                units += 1;
            }
            if data && rng.chance(5) {
                let timed = rng.chance(50).then(|| (base + now_ms) * data_rate / 1_000);
                inputs.push(MuxInput::Sample {
                    track: tracks.data.track_id,
                    sample: data_sample(timed),
                });
                units += 1;
            }
        }
        previous_end = base + length;
    }
    Stream {
        inputs,
        units,
        pcr_pid_change,
        bases_ms,
        breaks: timelines - 1,
    }
}

/// One parsed TS packet's fields the invariants need.
struct Packet<'a> {
    pid: u16,
    pusi: bool,
    payload: Option<&'a [u8]>,
    cc: u8,
    discontinuity: bool,
    pcr: Option<u64>,
}

fn parse(raw: &[u8]) -> Packet<'_> {
    let pid = (u16::from(raw[1] & 0x1F) << 8) | u16::from(raw[2]);
    let afc = (raw[3] >> 4) & 0x03;
    let mut offset = 4;
    let mut discontinuity = false;
    let mut pcr = None;
    if afc & 0x02 != 0 {
        let length = usize::from(raw[4]);
        if length > 0 {
            let flags = raw[5];
            discontinuity = flags & 0x80 != 0;
            if flags & 0x10 != 0 {
                let b = &raw[6..12];
                let base = (u64::from(b[0]) << 25)
                    | (u64::from(b[1]) << 17)
                    | (u64::from(b[2]) << 9)
                    | (u64::from(b[3]) << 1)
                    | (u64::from(b[4]) >> 7);
                let ext = (u64::from(b[4] & 0x01) << 8) | u64::from(b[5]);
                pcr = Some(base * 300 + ext);
            }
        }
        offset = 5 + length;
    }
    let payload = (afc & 0x01 != 0 && offset < PKT).then(|| &raw[offset..]);
    Packet {
        pid,
        pusi: raw[1] & 0x40 != 0,
        payload,
        cc: raw[3] & 0x0F,
        discontinuity,
        pcr,
    }
}

/// The PES decode time of a payload that starts a PES packet: its `DTS`, or
/// its `PTS` when it carries no `DTS`.
fn pes_decode_time(payload: &[u8]) -> Option<u64> {
    const PTS_ONLY: u8 = 0b10;
    const PTS_AND_DTS: u8 = 0b11;
    const FLAGS_SHIFT: u8 = 6;
    const PTS_AT: usize = 9;
    const DTS_AT: usize = PTS_AT + MARKED_FIELD_LEN;
    if payload.len() < DTS_AT + MARKED_FIELD_LEN || payload[..3] != [0, 0, 1] {
        return None;
    }
    let at = match payload[7] >> FLAGS_SHIFT {
        PTS_AND_DTS => DTS_AT,
        PTS_ONLY => PTS_AT,
        _ => return None,
    };
    let field: [u8; MARKED_FIELD_LEN] = payload[at..at + MARKED_FIELD_LEN].try_into().ok()?;
    Some(unpack_marked(&field).timestamp)
}

/// The PES `PTS` of a payload that starts a PES packet, if it has one.
fn pes_pts(payload: &[u8]) -> Option<u64> {
    if payload.len() < 14 || payload[..3] != [0, 0, 1] || payload[7] & 0x80 == 0 {
        return None;
    }
    let field: [u8; MARKED_FIELD_LEN] = payload[9..14].try_into().ok()?;
    Some(unpack_marked(&field).timestamp)
}

/// The video-stream PIDs a PMT section starting in `payload` declares via
/// `StreamType::is_video` (ISO/IEC 13818-1 Table 2-34), each merged into
/// `video_pids`. A section that is not a PMT or fails to parse leaves the set
/// as it was.
fn pmt_video_pids(payload: &[u8], video_pids: &mut std::collections::BTreeSet<u16>) {
    let pointer = usize::from(*payload.first().unwrap_or(&0));
    let Some(section) = payload
        .get(1 + pointer..)
        .filter(|s| s.first() == Some(&pmt::TABLE_ID))
    else {
        return;
    };
    let Ok(pmt) = PmtSection::parse(section) else {
        return;
    };
    for stream in &pmt.streams {
        if stream.stream_type.is_video() {
            video_pids.insert(stream.elementary_pid.value());
        }
    }
}

/// The `PCR_PID` of a PMT section starting in `payload` (§2.4.4.9).
fn pmt_pcr_pid(payload: &[u8]) -> Option<u16> {
    const TABLE_ID_PMT: u8 = 0x02;
    const PCR_PID_AT: usize = 8;
    let pointer = usize::from(*payload.first()?);
    let section = payload.get(1 + pointer..)?;
    if *section.first()? != TABLE_ID_PMT {
        return None;
    }
    let hi = *section.get(PCR_PID_AT)?;
    let lo = *section.get(PCR_PID_AT + 1)?;
    Some((u16::from(hi & 0x1F) << 8) | u16::from(lo))
}

/// What a stream that keeps every invariant carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// PES packets and sections.
    pub units: usize,
    /// PCRs flagged discontinuous: one per full-stream break.
    pub flagged_pcrs: usize,
}

/// The first invariant `stream` breaks, as a message, or the [`Report`] of
/// a stream that keeps them all.
///
/// - Continuity counters advance by one on each payload packet of a PID and
///   stay put on an adaptation-only one, unless the packet sets
///   `discontinuity_indicator` (§2.4.3.3).
/// - PCRs appear only on the PMT's `PCR_PID` (the PID a PMT update just moved
///   them from stays accepted until the first PCR on the new one: the update
///   can precede the old carrier's last packets, #5029), strictly increase and are at
///   most 100 ms apart (§2.7.2) except at a PCR flagged discontinuous
///   (§2.4.3.5); and, flagged or not, no run of PES between two PCRs spans
///   more than 100 ms of decode time, so a timeline without a PCR fails.
/// - Every PES decode time (`DTS`, else `PTS`) lies between the PCR at its
///   byte position and that PCR plus [`MAX_DTS_LEAD_MS`]: no PES of a new
///   time base precedes that base's first PCR. The PES ahead of the stream's
///   very first PCR have no clock to be measured against and are exempt.
/// - PAT and PMT repeat at most `psi_interval_ms` plus one packet slot apart,
///   on a clock that advances with the PCR and stands still across a flagged
///   discontinuity, checked at every PCR and at the end of the stream.
/// - Within one timeline (between full-stream breaks, each a PCR flagged
///   discontinuous), each PID's PES decode time (`DTS`, else `PTS`) is
///   non-decreasing in stream order, and never equal on a PID the PMT declares
///   a video stream (`StreamType::is_video`, ISO/IEC 13818-1 Table 2-34). A
///   PID's own packet flagged discontinuous (`§2.4.3.5`) starts its next PES
///   afresh.
/// - With `pts_order`, no PID's PES `PTS` steps back except at the first PES
///   after a packet of that PID flagged discontinuous (two data units may
///   share an instant).
pub fn check(stream: &[u8], psi_interval_ms: u64) -> Result<Report, String> {
    check_with(stream, psi_interval_ms, true)
}

/// [`check`] without the PTS order, for a stream whose pictures are
/// reordered (B-frames present PTS out of decode order).
pub fn check_reordered(stream: &[u8], psi_interval_ms: u64) -> Result<Report, String> {
    check_with(stream, psi_interval_ms, false)
}

fn ms(ticks_27mhz: u64) -> u64 {
    ticks_27mhz / CLOCK_27MHZ_PER_MS
}

fn psi_open_gaps(
    index: usize,
    last_psi: &std::collections::BTreeMap<u16, u64>,
    elapsed: u64,
    bound: u64,
) -> Result<(), String> {
    for (pid, at) in last_psi {
        if elapsed - at > bound {
            return Err(format!(
                "packet {index}: PID {pid:#x} not repeated for {} ms",
                ms(elapsed - at)
            ));
        }
    }
    Ok(())
}

fn pes_span(index: usize, span: Option<(u64, u64)>) -> Result<(), String> {
    match span {
        Some((low, high)) if high - low > PCR_MAX_INTERVAL_MS * CLOCK_27MHZ_PER_MS => Err(format!(
            "packet {index}: PES spanning {} ms of decode time without a PCR",
            ms(high - low)
        )),
        _ => Ok(()),
    }
}

/// Per-PID decode-time state of the current timeline: the last PES decode
/// time (`DTS`, else `PTS`) and a PID whose next PES starts the state afresh
/// (the PID's own packet carried `discontinuity_indicator`).
struct DecodeOrder {
    last_decode: std::collections::BTreeMap<u16, u64>,
    fresh_pids: std::collections::BTreeSet<u16>,
}

impl DecodeOrder {
    fn new() -> Self {
        Self {
            last_decode: std::collections::BTreeMap::new(),
            fresh_pids: std::collections::BTreeSet::new(),
        }
    }

    fn reset(&mut self) {
        self.last_decode.clear();
        self.fresh_pids.clear();
    }

    fn check(&mut self, index: usize, pid: u16, decode: u64, video: bool) -> Result<(), String> {
        let fresh = self.fresh_pids.remove(&pid);
        let Some(previous) = self.last_decode.insert(pid, decode) else {
            return Ok(());
        };
        if fresh {
            return Ok(());
        }
        let strict = video;
        let broken = if strict {
            decode <= previous
        } else {
            decode < previous
        };
        if broken {
            return Err(format!(
                "packet {index}: PID {pid:#x} decode time {decode} {} {previous}",
                if strict { "not after" } else { "before" }
            ));
        }
        Ok(())
    }
}

fn check_with(stream: &[u8], psi_interval_ms: u64, pts_order: bool) -> Result<Report, String> {
    const TS_TO_27MHZ: u64 = 300;
    let mut cc: std::collections::BTreeMap<u16, u8> = std::collections::BTreeMap::new();
    let mut pts: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
    let mut flagged_pids: std::collections::BTreeSet<u16> = std::collections::BTreeSet::new();
    let mut video_pids: std::collections::BTreeSet<u16> = std::collections::BTreeSet::new();
    let mut decode_order = DecodeOrder::new();
    let mut last_pcr: Option<u64> = None;
    let mut pcr_pid: Option<u16> = None;
    let mut outgoing_pcr_pid: Option<u16> = None;
    let mut span: Option<(u64, u64)> = None;
    let mut elapsed = 0u64;
    let mut last_psi: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
    let psi_bound = (psi_interval_ms + PACKET_SLOT_MS) * CLOCK_27MHZ_PER_MS;
    let max_lead = MAX_DTS_LEAD_MS * CLOCK_27MHZ_PER_MS;
    let mut report = Report {
        units: 0,
        flagged_pcrs: 0,
    };
    for (index, raw) in stream.chunks_exact(PKT).enumerate() {
        let packet = parse(raw);
        if packet.pid == PMT_PID
            && packet.pusi
            && let Some(payload) = packet.payload
        {
            if let Some(pid) = pmt_pcr_pid(payload)
                && pcr_pid != Some(pid)
            {
                outgoing_pcr_pid = pcr_pid;
                pcr_pid = Some(pid);
            }
            pmt_video_pids(payload, &mut video_pids);
        }
        if let Some(pcr) = packet.pcr {
            if pcr_pid == Some(packet.pid) {
                outgoing_pcr_pid = None;
            } else if outgoing_pcr_pid != Some(packet.pid) {
                return Err(format!(
                    "packet {index}: PCR on PID {:#x}, the PMT's PCR_PID is {pcr_pid:?}",
                    packet.pid
                ));
            }
            pes_span(index, span)?;
            span = None;
            if packet.discontinuity {
                report.flagged_pcrs += 1;
                decode_order.reset();
            } else if let Some(previous) = last_pcr {
                if pcr <= previous {
                    return Err(format!("packet {index}: PCR {pcr} not after {previous}"));
                }
                if pcr - previous > PCR_MAX_INTERVAL_MS * CLOCK_27MHZ_PER_MS {
                    return Err(format!(
                        "packet {index}: PCR interval {} ms",
                        ms(pcr - previous)
                    ));
                }
                elapsed += pcr - previous;
                psi_open_gaps(index, &last_psi, elapsed, psi_bound)?;
            }
            last_pcr = Some(pcr);
        }
        if let Some(previous) = cc.insert(packet.pid, packet.cc)
            && !packet.discontinuity
        {
            let expected = if packet.payload.is_some() {
                (previous + 1) & 0x0F
            } else {
                previous
            };
            if packet.cc != expected {
                return Err(format!(
                    "packet {index}: PID {:#x} continuity {} after {previous}",
                    packet.pid, packet.cc
                ));
            }
        }
        if packet.discontinuity {
            flagged_pids.insert(packet.pid);
            decode_order.fresh_pids.insert(packet.pid);
        }
        if packet.pid == 0 || packet.pid == PMT_PID {
            if let Some(previous) = last_psi.insert(packet.pid, elapsed)
                && elapsed - previous > psi_bound
            {
                return Err(format!(
                    "packet {index}: PID {:#x} repeated after {} ms",
                    packet.pid,
                    ms(elapsed - previous)
                ));
            }
            continue;
        }
        let Some(payload) = packet.payload.filter(|_| packet.pusi) else {
            continue;
        };
        report.units += 1;
        if let Some(decode) = pes_decode_time(payload) {
            decode_order.check(index, packet.pid, decode, video_pids.contains(&packet.pid))?;
            let decode = decode * TS_TO_27MHZ;
            if let Some(clock) = last_pcr
                && (decode < clock || decode - clock > max_lead)
            {
                return Err(format!(
                    "packet {index}: PID {:#x} decode time {} ms off the PCR {} ms",
                    packet.pid,
                    ms(decode),
                    ms(clock)
                ));
            }
            span = Some(span.map_or((decode, decode), |(low, high)| {
                (low.min(decode), high.max(decode))
            }));
        }
        let new_base = flagged_pids.remove(&packet.pid);
        if let Some(stamp) = pes_pts(payload).filter(|_| pts_order)
            && let Some(previous) = pts.insert(packet.pid, stamp)
            && !new_base
            && stamp < previous
        {
            return Err(format!(
                "packet {index}: PID {:#x} PTS {stamp} before {previous}",
                packet.pid
            ));
        }
    }
    let end = stream.len() / PKT;
    pes_span(end, span)?;
    psi_open_gaps(end, &last_psi, elapsed, psi_bound)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use broadcast_common::clock33::pack_marked;
    use broadcast_core::Serialize;
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::tables::SectionVersion;
    use dvb_si::tables::pat::{PatEntry, PatSection};
    use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
    use mpeg_ts::mux::SectionPacketiser;
    use mpeg_ts::pid::Pid;
    use mpeg_ts::ts::ContinuityCounter;

    use super::*;

    const PAT_PID: u16 = 0x0000;
    const VIDEO_PID: u16 = 0x0100;
    const AUDIO_PID: u16 = 0x0101;
    const PROGRAM_NUMBER: u16 = 1;
    const PTS_PREFIX: u8 = 0b0010;
    const VIDEO_STREAM_ID: u8 = 0xE0;
    const AUDIO_STREAM_ID: u8 = 0xC0;
    const TS_PER_PCR: u64 = 300;
    const FRAME_TICKS: u64 = 3_600;
    const FIRST_PCR: u64 = 90_000 * 300;
    const DISCONTINUITY_FLAG: u8 = 0x80;
    const PCR_FLAG: u8 = 0x10;
    const ADAPTATION_ONLY: u8 = 0x20;
    const PAYLOAD_ONLY: u8 = 0x10;
    const ADAPTATION_AND_PAYLOAD: u8 = 0x30;
    const PUSI: u8 = 0x40;
    const TS_PACKET_START: u8 = 0x47;
    const AF_LEN_PCR: u8 = 7;
    const AF_LEN_FLAGS_ONLY: u8 = 1;
    const STUFF: u8 = 0xFF;
    const PSI_INTERVAL_MS: u64 = 100;
    const PMT_VIDEO_STREAM_TYPE: StreamType = StreamType::H264;
    const PMT_AUDIO_STREAM_TYPE: StreamType = StreamType::AacAdts;

    /// A minimal compliant TS stream: one programme (a video PID and an audio
    /// PID, the video PCR_PID) whose PES the caller writes frame by frame.
    struct Synth {
        bytes: Vec<u8>,
        last_cc: std::collections::BTreeMap<u16, u8>,
    }

    impl Synth {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                last_cc: std::collections::BTreeMap::new(),
            }
        }

        /// The continuity counter for a payload-bearing packet: the next value
        /// after the last packet of `pid` (starts at 0).
        fn payload_cc(&mut self, pid: u16) -> u8 {
            let slot = self.last_cc.entry(pid).or_insert(0);
            let value = *slot;
            *slot = (*slot + 1) & 0x0F;
            value
        }

        fn write_packet(&mut self, pid: u16, payload: &[u8], pcr: Option<u64>, disc: bool) {
            let payload_free = payload.is_empty();
            let cc = if payload_free {
                self.last_cc
                    .get(&pid)
                    .map_or(0, |next| next.wrapping_sub(1) & 0x0F)
            } else {
                self.payload_cc(pid)
            };
            let mut packet = [STUFF; PKT];
            packet[0] = TS_PACKET_START;
            let pusi = if payload_free { 0 } else { PUSI };
            packet[1] = pusi | ((pid >> 8) as u8 & 0x1F);
            packet[2] = (pid & 0xFF) as u8;
            if pcr.is_some() || disc {
                let mut flags = 0u8;
                if disc {
                    flags |= DISCONTINUITY_FLAG;
                }
                let afc = if payload_free {
                    ADAPTATION_ONLY
                } else {
                    ADAPTATION_AND_PAYLOAD
                };
                packet[3] = afc | (cc & 0x0F);
                if let Some(pcr) = pcr {
                    flags |= PCR_FLAG;
                    let base = pcr / TS_PER_PCR;
                    let ext = (pcr % TS_PER_PCR) as u16;
                    packet[4] = AF_LEN_PCR;
                    packet[5] = flags;
                    packet[6] = (base >> 25) as u8;
                    packet[7] = (base >> 17) as u8;
                    packet[8] = (base >> 9) as u8;
                    packet[9] = (base >> 1) as u8;
                    packet[10] = (((base & 1) as u8) << 7) | 0x7E | ((ext >> 8) as u8 & 1);
                    packet[11] = (ext & 0xFF) as u8;
                    let take = payload.len().min(PKT - 12);
                    packet[12..12 + take].copy_from_slice(&payload[..take]);
                } else {
                    packet[4] = AF_LEN_FLAGS_ONLY;
                    packet[5] = flags;
                    let take = payload.len().min(PKT - 6);
                    packet[6..6 + take].copy_from_slice(&payload[..take]);
                }
            } else {
                packet[3] = PAYLOAD_ONLY | (cc & 0x0F);
                let take = payload.len().min(PKT - 4);
                packet[4..4 + take].copy_from_slice(&payload[..take]);
            }
            self.bytes.extend_from_slice(&packet);
        }

        /// Write one PES as one TS packet (`small` payloads only), with a
        /// PTS-only header carrying `stamp` and, when `pcr` is `Some`, that
        /// PCR in the same packet's adaptation field.
        fn pes(&mut self, pid: u16, stream_id: u8, stamp: u64, pcr: Option<u64>) {
            let mut pes = vec![0u8, 0, 1, stream_id, 0, 0, 0x80, 0x80];
            pes.push(5);
            pes.extend_from_slice(&pack_marked(stamp, PTS_PREFIX));
            self.write_packet(pid, &pes, pcr, false);
        }

        /// A full-stream break: a PCR-only packet on the video PID flagged
        /// `discontinuity_indicator`.
        fn break_pcr(&mut self, pcr: u64) {
            self.write_packet(VIDEO_PID, &[], Some(pcr), true);
        }

        /// One PES whose TS packet is flagged `discontinuity_indicator` (a
        /// per-PID time-base restart, no PCR).
        fn flagged_pes(&mut self, pid: u16, stream_id: u8, stamp: u64) {
            let mut pes = vec![0u8, 0, 1, stream_id, 0, 0, 0x80, 0x80];
            pes.push(5);
            pes.extend_from_slice(&pack_marked(stamp, PTS_PREFIX));
            self.write_packet(pid, &pes, None, true);
        }

        fn psi(&mut self) {
            let pat = PatSection::new(
                1,
                0,
                true,
                0,
                0,
                vec![PatEntry::new(PROGRAM_NUMBER, Pid::from_const(PMT_PID))],
            );
            let pat = pat.try_to_bytes().expect("pat");
            let mut packetiser = SectionPacketiser::with_continuity(
                Pid::from_const(PAT_PID),
                ContinuityCounter::from_wire_masked(self.payload_cc(PAT_PID)),
            );
            for packet in packetiser.packetise(&[&pat]) {
                self.bytes.extend_from_slice(&packet);
            }
            let pmt = PmtSection::new(
                PROGRAM_NUMBER,
                SectionVersion::new(0, true, 0, 0),
                Pid::from_const(VIDEO_PID),
                DescriptorLoop::from(&[][..]),
                vec![
                    PmtStream::new(
                        PMT_VIDEO_STREAM_TYPE,
                        Pid::from_const(VIDEO_PID),
                        DescriptorLoop::from(&[][..]),
                    ),
                    PmtStream::new(
                        PMT_AUDIO_STREAM_TYPE,
                        Pid::from_const(AUDIO_PID),
                        DescriptorLoop::from(&[][..]),
                    ),
                ],
            );
            let pmt = pmt.try_to_bytes().expect("pmt");
            let mut packetiser = SectionPacketiser::with_continuity(
                Pid::from_const(PMT_PID),
                ContinuityCounter::from_wire_masked(self.payload_cc(PMT_PID)),
            );
            for packet in packetiser.packetise(&[&pmt]) {
                self.bytes.extend_from_slice(&packet);
            }
        }
    }

    /// The DTS the first PES of the synthetic stream carries.
    const BASE: u64 = FIRST_PCR / TS_PER_PCR;

    #[test]
    fn increasing_video_and_audio_decode_times_pass() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(VIDEO_PID, VIDEO_STREAM_ID, BASE, Some(FIRST_PCR));
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE, None);
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE, None);
        synth.pes(
            VIDEO_PID,
            VIDEO_STREAM_ID,
            BASE + FRAME_TICKS,
            Some(FIRST_PCR + FRAME_TICKS * TS_PER_PCR),
        );
        check(&synth.bytes, PSI_INTERVAL_MS).expect("increasing video, repeated audio");
    }

    #[test]
    fn a_repeated_video_decode_time_is_rejected() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(VIDEO_PID, VIDEO_STREAM_ID, BASE + 1, Some(FIRST_PCR));
        synth.pes(
            VIDEO_PID,
            VIDEO_STREAM_ID,
            BASE + 1,
            Some(FIRST_PCR + TS_PER_PCR),
        );
        let err = check(&synth.bytes, PSI_INTERVAL_MS).expect_err("duplicated video decode time");
        assert!(err.contains("decode time"), "{err}");
        assert!(err.contains("not after"), "{err}");
    }

    #[test]
    fn a_backward_audio_decode_time_is_rejected() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(VIDEO_PID, VIDEO_STREAM_ID, BASE, Some(FIRST_PCR));
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + FRAME_TICKS, None);
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE, None);
        let err =
            check_reordered(&synth.bytes, PSI_INTERVAL_MS).expect_err("backward audio decode time");
        assert!(err.contains("decode time"), "{err}");
        assert!(err.contains("before"), "{err}");
    }

    #[test]
    fn a_flagged_break_restarts_a_pids_decode_order() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(VIDEO_PID, VIDEO_STREAM_ID, BASE, Some(FIRST_PCR));
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + FRAME_TICKS, None);
        synth.break_pcr(FIRST_PCR);
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + 1, None);
        check_reordered(&synth.bytes, PSI_INTERVAL_MS).expect("the break resets the timeline");
    }

    #[test]
    fn a_pids_own_discontinuity_restarts_its_decode_order() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(VIDEO_PID, VIDEO_STREAM_ID, BASE, Some(FIRST_PCR));
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + FRAME_TICKS, None);
        synth.flagged_pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + 1);
        synth.pes(AUDIO_PID, AUDIO_STREAM_ID, BASE + 1 + 1, None);
        check(&synth.bytes, PSI_INTERVAL_MS).expect("the flagged packet restarts the audio PID");
    }

    #[test]
    fn a_backward_video_decode_time_is_rejected_by_check_reordered() {
        let mut synth = Synth::new();
        synth.psi();
        synth.pes(
            VIDEO_PID,
            VIDEO_STREAM_ID,
            BASE + FRAME_TICKS,
            Some(FIRST_PCR),
        );
        synth.pes(
            VIDEO_PID,
            VIDEO_STREAM_ID,
            BASE + 1,
            Some(FIRST_PCR + TS_PER_PCR),
        );
        let err = check_reordered(&synth.bytes, PSI_INTERVAL_MS).expect_err("backward video DTS");
        assert!(err.contains("not after"), "{err}");
    }
}
