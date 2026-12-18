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
use broadcast_core::ids::TrackId;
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

/// A deterministic xorshift64* generator: no dependency, the same stream for
/// the same seed everywhere.
pub struct Rng(u64);

impl Rng {
    /// A generator for `seed` (any value, zero included).
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// The next 64 random bits.
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `low..=high`.
    pub fn range(&mut self, low: i64, high: i64) -> i64 {
        let span = u64::try_from(high - low + 1).expect("a non-empty range");
        low + i64::try_from(self.next() % span).expect("in range")
    }

    /// `true` with probability `percent` / 100.
    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// The tracks a generated stream uses.
#[derive(Clone)]
pub struct Tracks {
    pub video: TrackSpec,
    pub audio: TrackSpec,
    pub cues: TrackSpec,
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

/// The stream for `seed`. `allow_pcr_pid_change` is off for a path that
/// fixes the track set before the first sample (a push egress).
pub fn stream(seed: u64, tracks: &Tracks, allow_pcr_pid_change: bool) -> Stream {
    let mut rng = Rng::new(seed);
    let timelines = usize::try_from(rng.range(2, 6)).expect("small");
    let cues = rng.chance(50);
    let pcr_pid_change = allow_pcr_pid_change && rng.chance(30);
    let audio_rate = i64::from(tracks.audio.timescale.get());
    let video_rate = i64::from(tracks.video.timescale.get());
    let mut inputs = vec![MuxInput::Track(Box::new(tracks.audio.clone()))];
    if !pcr_pid_change {
        inputs.push(MuxInput::Track(Box::new(tracks.video.clone())));
    }
    if cues {
        inputs.push(MuxInput::Track(Box::new(tracks.cues.clone())));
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
        let stall = rng.chance(40).then(|| {
            let from = rng.range(0, length / 2);
            (from, from + rng.range(200, 700))
        });
        let joins_at = (pcr_pid_change && timeline == 0).then(|| rng.range(100, length / 2));
        if cues {
            inputs.push(MuxInput::Sample {
                track: tracks.cues.track_id,
                sample: cue(&tracks.cue),
            });
            units += 1;
        }
        let mut video_ms = 0i64;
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
            if video_next || audio_ms >= length {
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
            } else {
                let dts = base * audio_rate / 1_000 + audio_index * AAC_FRAME_SAMPLES;
                inputs.push(MuxInput::Sample {
                    track: tracks.audio.track_id,
                    sample: audio_frame(dts),
                });
                units += 1;
                audio_index += 1;
            }
            if cues && rng.chance(2) {
                inputs.push(MuxInput::Sample {
                    track: tracks.cues.track_id,
                    sample: cue(&tracks.cue),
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

/// The PES `PTS` of a payload that starts a PES packet, if it has one.
fn pes_pts(payload: &[u8]) -> Option<u64> {
    if payload.len() < 14 || payload[..3] != [0, 0, 1] || payload[7] & 0x80 == 0 {
        return None;
    }
    let field: [u8; MARKED_FIELD_LEN] = payload[9..14].try_into().ok()?;
    Some(unpack_marked(&field).timestamp)
}

/// The first invariant `stream` breaks, as a message, or `Ok` with the number
/// of units (PES packets and sections) it carries.
///
/// - Continuity counters advance by one on each payload packet of a PID,
///   unless the packet sets `discontinuity_indicator` (§2.4.3.3).
/// - The programme's PCRs strictly increase, at most 100 ms apart (§2.7.2),
///   except at a PCR flagged discontinuous (§2.4.3.5).
/// - PAT and PMT repeat at most `psi_interval_ms` plus one packet slot apart,
///   measured on a clock that advances with the PCR and stands still across
///   a flagged discontinuity, so the seam counts too.
/// - Each PID's PES `PTS` strictly increases except at its flagged packet.
pub fn check(stream: &[u8], psi_interval_ms: u64) -> Result<usize, String> {
    check_with(stream, psi_interval_ms, true)
}

/// [`check`] without the PTS order, for a stream whose pictures are
/// reordered (B-frames present PTS out of decode order).
pub fn check_reordered(stream: &[u8], psi_interval_ms: u64) -> Result<usize, String> {
    check_with(stream, psi_interval_ms, false)
}

fn check_with(stream: &[u8], psi_interval_ms: u64, pts_order: bool) -> Result<usize, String> {
    let mut cc: std::collections::BTreeMap<u16, u8> = std::collections::BTreeMap::new();
    let mut pts: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
    let mut last_pcr: Option<u64> = None;
    let mut elapsed = 0u64;
    let mut last_psi: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
    let psi_bound = (psi_interval_ms + PACKET_SLOT_MS) * CLOCK_27MHZ_PER_MS;
    let mut units = 0;
    for (index, raw) in stream.chunks_exact(PKT).enumerate() {
        let packet = parse(raw);
        if let Some(pcr) = packet.pcr {
            if let Some(previous) = last_pcr
                && !packet.discontinuity
            {
                if pcr <= previous {
                    return Err(format!("packet {index}: PCR {pcr} not after {previous}"));
                }
                if pcr - previous > PCR_MAX_INTERVAL_MS * CLOCK_27MHZ_PER_MS {
                    return Err(format!(
                        "packet {index}: PCR interval {} ms",
                        (pcr - previous) / CLOCK_27MHZ_PER_MS
                    ));
                }
                elapsed += pcr - previous;
                for (pid, at) in &last_psi {
                    if elapsed - at > psi_bound {
                        return Err(format!(
                            "packet {index}: PID {pid:#x} not repeated for {} ms",
                            (elapsed - at) / CLOCK_27MHZ_PER_MS
                        ));
                    }
                }
            }
            last_pcr = Some(pcr);
        }
        if packet.payload.is_some() {
            if let Some(previous) = cc.insert(packet.pid, packet.cc)
                && !packet.discontinuity
                && packet.cc != (previous + 1) & 0x0F
            {
                return Err(format!(
                    "packet {index}: PID {:#x} continuity {} after {previous}",
                    packet.pid, packet.cc
                ));
            }
        }
        if packet.pid == 0 || packet.pid == PMT_PID {
            if let Some(previous) = last_psi.insert(packet.pid, elapsed)
                && elapsed - previous > psi_bound
            {
                return Err(format!(
                    "packet {index}: PID {:#x} repeated after {} ms",
                    packet.pid,
                    (elapsed - previous) / CLOCK_27MHZ_PER_MS
                ));
            }
            continue;
        }
        if packet.pusi
            && let Some(payload) = packet.payload
        {
            units += 1;
            if let Some(stamp) = pes_pts(payload).filter(|_| pts_order) {
                if let Some(previous) = pts.insert(packet.pid, stamp)
                    && !packet.discontinuity
                    && stamp <= previous
                {
                    return Err(format!(
                        "packet {index}: PID {:#x} PTS {stamp} not after {previous}",
                        packet.pid
                    ));
                }
            }
        }
    }
    Ok(units)
}
