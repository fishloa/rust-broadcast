use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use transmux::segmenter::PendingLimits;
use transmux::{CodecConfig, Sample, TrackSpec};

pub const TIMESCALES: [u32; 6] = [1, 25, 1_000, 44_100, 48_000, 90_000];
pub const ID_LEN: usize = 4;
const MAX_TRACKS: usize = 3;
const MAX_OPS: usize = 192;
const MAX_PAYLOAD: usize = 24;
const START_DTS: [i64; 6] = [0, 0, 1_000, 90_000, -90_000, 1 << 40];
const HUGE_STEP: i64 = 1 << 36;
const GOP_RESERVE: usize = 32;
const FILLER_KIND: u8 = 6;
/// Frames a second of each script track's clock holds.
pub const FRAMES_PER_SEC: i64 = 25;
/// Frames in one reorder group of a clean reordering script (`P B B`).
pub const REORDER_GROUP_FRAMES: i64 = 3;
/// The layout bit of a script whose video reorders: a clean script then
/// presents each group of [`REORDER_GROUP_FRAMES`] frames after its first.
pub const REORDER_LAYOUT_BIT: u8 = 0x80;

pub struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }
}

pub fn video_spec(track: u32, timescale: u32) -> TrackSpec {
    let record = isobmff::AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 0,
        profile_compatibility: 0,
        level_indication: 0,
        length_size_minus_one: 3,
        sps: Vec::new(),
        pps: Vec::new(),
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: Vec::new(),
    };
    TrackSpec::new(
        TrackId::new(track),
        Timescale::try_new(timescale).expect("nonzero"),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(record),
            width: 0,
            height: 0,
        },
    )
}

pub fn audio_spec(track: u32, timescale: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(track),
        Timescale::try_new(timescale).expect("nonzero"),
        CodecConfig::Aac {
            esds: isobmff::mp4esds::EsdsBox::new(isobmff::mp4esds::ESDescriptor::new(
                1,
                0,
                Some(isobmff::mp4esds::DecoderConfigDescriptor::new(
                    0x40,
                    0x05,
                    false,
                    0,
                    0,
                    0,
                    Some(isobmff::mp4esds::DecoderSpecificInfo::new(vec![0x12, 0x10])),
                )),
                Some(isobmff::mp4esds::SLConfigDescriptor::predefined_two()),
            )),
            channel_count: 2,
            sample_rate: 48_000,
            sample_size: 16,
        },
    )
}

pub enum Op {
    Sample { track: usize, sample: Sample },
    Discontinuity(Option<usize>),
    Flush,
    Announce(usize),
    Remove(usize),
    StartAt { track: usize, base: u64 },
}

#[derive(Clone, Copy, Debug)]
pub struct Sent {
    pub track: usize,
    pub len: usize,
    pub sync: bool,
    pub dts: i64,
    pub pts: i64,
    pub duration: Option<u32>,
}

pub struct Script {
    pub specs: Vec<TrackSpec>,
    pub video_index: Option<usize>,
    pub ops: Vec<Op>,
    pub sent: BTreeMap<u32, Sent>,
    pub clean: bool,
    pub limits: PendingLimits,
    pub flags: u8,
}

struct TrackClock {
    dts: i64,
    frame: i64,
    start: i64,
    index: i64,
    gop_base: i64,
    gop_len: i64,
}

impl TrackClock {
    fn gop_closed(&self, video: bool, reorder: bool) -> bool {
        !(video && reorder) || self.index == 0 || self.index == self.gop_base + self.gop_len
    }

    fn clean(&mut self, video: bool, reorder: bool, gop_triples: i64) -> (i64, i64, bool) {
        let dts = self
            .start
            .saturating_add(self.index.saturating_mul(self.frame));
        if !(video && reorder) {
            self.index += 1;
            return (dts, dts, true);
        }
        if self.index == self.gop_base + self.gop_len {
            self.gop_base = self.index;
            self.gop_len = 1 + REORDER_GROUP_FRAMES * gop_triples;
        }
        let j = self.index - self.gop_base;
        let display = if j == 0 {
            0
        } else {
            (j - 1) / REORDER_GROUP_FRAMES * REORDER_GROUP_FRAMES
                + [3, 1, 2][((j - 1) % REORDER_GROUP_FRAMES) as usize]
        };
        let pts = self
            .start
            .saturating_add((self.gop_base + display + 2).saturating_mul(self.frame));
        self.index += 1;
        (dts, pts, j == 0)
    }
}

fn step_ticks(sel: u8, frame: i64, timescale: i64) -> i64 {
    match sel & 7 {
        0 => 0,
        1 => 1,
        2 | 3 | 4 => frame,
        5 => frame.saturating_mul(2),
        6 => timescale,
        _ => HUGE_STEP,
    }
}

impl Script {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut c = Cursor::new(data);
        let layout = c.byte()?;
        let tsel = c.byte()?;
        let limit = c.byte()?;
        let start = c.byte()?;
        let flags = c.byte()?;
        let mut specs = Vec::new();
        let mut video_index = None;
        let track_count = usize::from(layout & 3) % MAX_TRACKS + 1;
        for index in 0..track_count {
            let timescale = TIMESCALES[usize::from((tsel >> (index * 3)) & 7) % TIMESCALES.len()];
            let audio = (layout >> (2 + index)) & 1 == 1;
            let id = u32::try_from(index).ok()? + 1;
            if audio {
                specs.push(audio_spec(id, timescale));
            } else {
                if video_index.is_none() {
                    video_index = Some(index);
                }
                specs.push(video_spec(id, timescale));
            }
        }
        let limits = PendingLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_samples(NonZeroUsize::new(usize::from(limit & 0x3f) + 1)?)
            .with_max_bytes(NonZeroUsize::new(1 << 20)?);
        let mut clocks: Vec<TrackClock> = specs
            .iter()
            .enumerate()
            .map(|(i, spec)| {
                let ts = i64::from(spec.timescale.get());
                let first = START_DTS[usize::from((start >> (i * 3)) & 7) % START_DTS.len()]
                    .saturating_mul(ts)
                    / 90_000;
                TrackClock {
                    dts: first,
                    frame: (ts / FRAMES_PER_SEC).max(1),
                    start: first,
                    index: 0,
                    gop_base: 0,
                    gop_len: 1,
                }
            })
            .collect();
        let reorder = layout & REORDER_LAYOUT_BIT != 0;
        let clean = flags & 0x80 != 0;
        let mut ops = Vec::new();
        let mut sent = BTreeMap::new();
        let mut next_id: u32 = 0;
        let video_track = video_index.unwrap_or(0);
        loop {
            let open = clean
                && clocks
                    .iter()
                    .enumerate()
                    .any(|(i, k)| !k.gop_closed(video_index == Some(i), reorder));
            let past = ops.len() >= MAX_OPS;
            if past && !open || ops.len() >= MAX_OPS + GOP_RESERVE {
                break;
            }
            let synthetic = past || open && c.is_empty();
            let kind = if synthetic {
                FILLER_KIND | (video_track as u8) << 4
            } else if let Some(kind) = c.byte() {
                kind
            } else {
                break;
            };
            let track = usize::from(kind >> 4) % specs.len();
            match kind & 0xf {
                0 | 1 | 2
                    if clean
                        && !specs.iter().enumerate().all(|(i, _)| {
                            clocks[i].gop_closed(video_index == Some(i), reorder)
                        }) => {}
                0 => ops.push(Op::Flush),
                1 => ops.push(Op::Discontinuity(None)),
                2 => ops.push(Op::Discontinuity(Some(track))),
                3 => ops.push(Op::Announce(track)),
                4 => ops.push(Op::Remove(track)),
                5 => ops.push(Op::StartAt {
                    track,
                    base: u64::try_from(ops.len())
                        .ok()?
                        .saturating_mul(clocks[track].frame.unsigned_abs()),
                }),
                _ => {
                    let (Some(step), Some(shape), Some(dur), Some(size)) = (
                        if synthetic {
                            Some(0)
                        } else {
                            c.byte().or(open.then_some(0))
                        },
                        if synthetic {
                            Some(0)
                        } else {
                            c.byte().or(open.then_some(0))
                        },
                        if synthetic {
                            Some(0)
                        } else {
                            c.byte().or(open.then_some(0))
                        },
                        if synthetic {
                            Some(0)
                        } else {
                            c.byte().or(open.then_some(0))
                        },
                    ) else {
                        break;
                    };
                    let ts = i64::from(specs[track].timescale.get());
                    let clock = &mut clocks[track];
                    let video = video_index == Some(track);
                    let (dts, pts, sync, duration) = if clean {
                        let (dts, pts, sync) = clock.clean(video, reorder, i64::from(step & 7) + 1);
                        let sync = if video { sync } else { true };
                        (dts, pts, sync, u32::try_from(clock.frame).ok())
                    } else {
                        clock.dts = clock.dts.saturating_add(step_ticks(step, clock.frame, ts));
                        if step & 0x40 != 0 {
                            clock.dts =
                                clock
                                    .dts
                                    .saturating_sub(step_ticks(step >> 3, clock.frame, ts));
                        }
                        let offset = match (reorder, shape & 7) {
                            (false, _) | (_, 0) => 0,
                            (_, 1) => clock.frame,
                            (_, 2) => clock.frame.saturating_mul(2),
                            (_, 3) => -clock.frame,
                            (_, 4) => clock.frame.saturating_mul(3),
                            (_, 5) => HUGE_STEP,
                            (_, 6) => -HUGE_STEP,
                            _ => 1,
                        };
                        let duration = match dur & 7 {
                            0 => None,
                            1 => Some(0),
                            2..=4 => u32::try_from(clock.frame).ok(),
                            5 => u32::try_from(clock.frame.saturating_mul(2)).ok(),
                            6 => Some(u32::MAX),
                            _ => Some(1),
                        };
                        let sync = if video {
                            (shape >> 3) & 3 == 0
                        } else {
                            shape & 0x80 == 0
                        };
                        (clock.dts, clock.dts.saturating_add(offset), sync, duration)
                    };
                    let payload = usize::from(size) % MAX_PAYLOAD;
                    let mut bytes = next_id.to_be_bytes().to_vec();
                    bytes.resize(ID_LEN + payload, 0xAB);
                    sent.insert(
                        next_id,
                        Sent {
                            track,
                            len: bytes.len(),
                            sync,
                            dts,
                            pts,
                            duration,
                        },
                    );
                    next_id += 1;
                    let sample = Sample::new(bytes, Some(dts), Some(pts), duration, sync).ok()?;
                    ops.push(Op::Sample { track, sample });
                }
            }
        }
        Some(Self {
            specs,
            video_index,
            clean,
            ops,
            sent,
            limits,
            flags,
        })
    }

    pub fn ids_in_mdat(&self, bytes: &[u8]) -> Vec<u32> {
        let mut ids = Vec::new();
        let mut at = 0;
        while at + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four")) as usize;
            assert!(
                size >= 8 && at + size <= bytes.len(),
                "malformed box in output"
            );
            if &bytes[at + 4..at + 8] == b"mdat" {
                let mut p = at + 8;
                while p < at + size {
                    let id = u32::from_be_bytes(bytes[p..p + ID_LEN].try_into().expect("id"));
                    let sent = self.sent.get(&id).expect("an unknown sample id in output");
                    ids.push(id);
                    p += sent.len;
                }
                assert_eq!(p, at + size, "mdat does not tile into whole samples");
            }
            at += size;
        }
        assert_eq!(at, bytes.len());
        ids
    }
}

pub fn model_ticks(samples: &[&Sent], mut previous_dts: Option<i64>) -> u64 {
    let mut total = 0u64;
    for s in samples {
        total = total.saturating_add(match s.duration {
            Some(d) if d > 0 => u64::from(d),
            _ => previous_dts.map_or(0, |p| s.dts.saturating_sub(p).max(0) as u64),
        });
        previous_dts = Some(s.dts);
    }
    total
}

pub fn presented_span(samples: &[&Sent]) -> Option<u64> {
    let mut run: Vec<(i64, u32)> = samples
        .iter()
        .map(|s| (s.pts, s.duration.unwrap_or(0)))
        .collect();
    run.sort_unstable();
    let contiguous = run
        .windows(2)
        .all(|w| i128::from(w[0].0) + i128::from(w[0].1) == i128::from(w[1].0));
    contiguous.then(|| run.iter().map(|p| u64::from(p.1)).sum())
}

/// Each track's span over `ids`, each sample measured from the previous one of
/// its own track, unless a break naming that track (or every track) came
/// between them (`opens_timeline` holds the ids of those samples): then it
/// opens a new timeline and is measured from nothing.
pub fn track_spans(
    script: &Script,
    ids: &[u32],
    previous: &[Option<i64>],
    opens_timeline: &BTreeSet<u32>,
) -> Vec<u64> {
    (0..script.specs.len())
        .map(|track| {
            let mut last = previous[track];
            let mut total = 0u64;
            for id in ids.iter().filter(|id| script.sent[*id].track == track) {
                let sent = &script.sent[id];
                if opens_timeline.contains(id) {
                    last = None;
                }
                total = total.saturating_add(model_ticks(&[sent], last));
                last = Some(sent.dts);
            }
            total
        })
        .collect()
}

pub fn last_dts(script: &Script, ids: &[u32], previous: &mut [Option<i64>]) {
    for id in ids {
        let sent = &script.sent[id];
        previous[sent.track] = Some(sent.dts);
    }
}

/// The track a part or segment states its duration from: the anchor when it
/// holds any time, else the first track of the most preferred media type
/// (video, then audio) that does; none when no track has time.
pub fn stating(script: &Script, anchor: usize, spans: &[u64]) -> Option<usize> {
    if spans[anchor] > 0 {
        return Some(anchor);
    }
    (0..spans.len())
        .filter(|&track| spans[track] > 0)
        .min_by_key(|&track| (!script.specs[track].config.is_video(), track))
}
