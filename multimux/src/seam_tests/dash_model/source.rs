//! A live source made up from a seed: irregular key frames, sound whose frames do not end with
//! the picture, tracks that come, go and fall silent. Every sample carries its own number, so what
//! is in a served segment is known without trusting any time stated about it.

use std::ops::Range;
use std::sync::OnceLock;

use broadcast_core::ids::TrackId;
use test_harness::values::timescale;
use transmux::pipeline::{Sample, TrackSpec};

const NAL_KEY: u8 = 0x65;
const NAL_OTHER: u8 = 0x41;
const NUMBER_BYTES: usize = size_of::<u64>();
/// Pictures in decode order between two references: one reference and two B-pictures.
const REORDERED: u64 = 3;
/// Far more than any threshold a break is told by, and less than any clock wraps at.
const CLOCK_JUMP_S: i64 = 50_000;

/// The shortest and the longest time between two key frames.
const KEY_FRAMES_S: [(f64, f64); 5] = [
    (1.92, 1.92),
    (2.0, 2.0),
    (5.0, 5.0),
    (0.3, 4.0),
    (0.3, 12.0),
];

/// SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn between(&mut self, from: f64, to: f64) -> f64 {
        from + (to - from) * (self.next() as f64 / u64::MAX as f64)
    }

    pub fn one_of<T: Copy>(&mut self, of: &[T]) -> T {
        of[(self.next() % of.len() as u64) as usize]
    }
}

struct Track {
    spec: TrackSpec,
    video: bool,
    frame: u32,
    /// Ticks from the source's start to the track's first frame.
    shift: i64,
    /// Frames so far.
    frames: i64,
    silent: Range<f64>,
}

impl Track {
    /// Ticks since the source's start of the frame `ahead` frames from the next one.
    fn at(&self, ahead: i64) -> i64 {
        self.shift + (self.frames + ahead) * i64::from(self.frame)
    }

    fn seconds(&self, ticks: i64) -> f64 {
        ticks as f64 / f64::from(self.spec.timescale.get())
    }
}

pub struct Source {
    tracks: Vec<Track>,
    reordered: bool,
    key_frames: Range<f64>,
    next_key: f64,
    in_group: u64,
    clock_s: i64,
    /// When the sample of each number is presented on the source's own clock, seconds.
    pub shown: Vec<f64>,
}

/// What the source delivers nothing of for a while.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Silent {
    Nothing,
    /// Each sound track may start late, end early or fall silent.
    Sound,
    Picture,
    Everything,
}

/// What a scenario asks of its source.
pub struct Shape {
    /// `(timescale, frame duration)` of the picture, one of which is taken.
    pub pictures: &'static [(u32, u32)],
    pub reordered: bool,
    pub silent: Silent,
    pub seconds: f64,
}

fn sound(id: u32) -> TrackSpec {
    static SPEC: OnceLock<TrackSpec> = OnceLock::new();
    let spec = SPEC.get_or_init(|| {
        let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"));
        let tracks = media.expect("the capture").tracks;
        let sound = tracks
            .into_iter()
            .find(|track| track.spec.config.is_audio());
        sound.expect("its sound").spec
    });
    let mut spec = spec.clone();
    spec.track_id = TrackId::new(id);
    spec
}

impl Source {
    pub fn new(shape: &Shape, random: &mut Random) -> Self {
        const AAC_FRAME: u32 = 1024;
        let (scale, frame) = random.one_of(shape.pictures);
        let mut picture = crate::seam_tests::support::track_spec();
        picture.timescale = timescale(scale);
        // The first segment has closed by then: key frames are at most 12 s apart.
        let lost = random.between(13.0, shape.seconds / 2.0);
        let lost = lost..lost + random.between(1.0, 30.0);
        let mut tracks = vec![Track {
            spec: picture,
            video: true,
            frame,
            shift: 0,
            frames: 0,
            silent: match shape.silent {
                Silent::Picture | Silent::Everything => lost.clone(),
                Silent::Nothing | Silent::Sound => 0.0..0.0,
            },
        }];
        for id in 0..random.next() % 3 {
            let from = random.between(1.0, shape.seconds);
            let silent = match random.next() % 4 {
                _ if shape.silent == Silent::Everything => lost.clone(),
                _ if shape.silent != Silent::Sound => 0.0..0.0,
                0 => 0.0..from / 2.0,
                1 => from..f64::MAX,
                2 => from..from + random.between(3.0, 30.0),
                _ => 0.0..0.0,
            };
            tracks.push(Track {
                spec: sound(2 + id as u32),
                video: false,
                frame: AAC_FRAME,
                shift: (random.next() % u64::from(AAC_FRAME)) as i64,
                frames: 0,
                silent,
            });
        }
        let (from, to) = random.one_of(&KEY_FRAMES_S);
        Source {
            tracks,
            reordered: shape.reordered,
            key_frames: from..to,
            next_key: 0.0,
            in_group: 0,
            clock_s: 0,
            shown: Vec::new(),
        }
    }

    pub fn specs(&self) -> Vec<TrackSpec> {
        self.tracks.iter().map(|track| track.spec.clone()).collect()
    }

    /// When the next sample is due: the source's own clock, seconds from its start.
    pub fn now(&self) -> f64 {
        self.next_track().0
    }

    fn next_track(&self) -> (f64, usize) {
        let due = self.tracks.iter().enumerate();
        due.map(|(index, track)| (track.seconds(track.at(0)), index))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .expect("a picture")
    }

    /// The source's time stamps go to another place, and no media is lost.
    pub fn jump(&mut self) {
        self.clock_s = if self.clock_s == 0 { CLOCK_JUMP_S } else { 0 };
        self.begin_group();
    }

    /// The next picture is a key frame, as in the first of a new connection.
    pub fn begin_group(&mut self) {
        self.next_key = 0.0;
        self.in_group = 1;
    }

    /// The next sample in decode order and its track, or `None` for a frame of a silent track.
    pub fn next(&mut self, random: &mut Random) -> Option<(TrackId, Sample)> {
        let (now, index) = self.next_track();
        let track = &mut self.tracks[index];
        let mut later = 0;
        let mut key = true;
        if track.video {
            key = now >= self.next_key
                && (!self.reordered || self.in_group % REORDERED == 1 || self.in_group == 0);
            if key {
                self.next_key =
                    now + random.between(self.key_frames.start, self.key_frames.end) - 1e-6;
                self.in_group = 0;
            }
            if self.reordered {
                later = match (self.in_group, self.in_group % REORDERED) {
                    (0, _) => 1,
                    (_, 1) => 3,
                    _ => 0,
                };
            }
            self.in_group += 1;
        }
        let (decoded, presented) = (track.at(0), track.at(later));
        let heard = !track.silent.contains(&now);
        track.frames += 1;
        if !heard {
            if track.video {
                self.begin_group();
            }
            return None;
        }
        let mut data = if track.video {
            let nal = u32::try_from(1 + NUMBER_BYTES).expect("fits");
            [
                &nal.to_be_bytes()[..],
                &[if key { NAL_KEY } else { NAL_OTHER }],
            ]
            .concat()
        } else {
            Vec::new()
        };
        data.extend_from_slice(&(self.shown.len() as u64).to_be_bytes());
        self.shown.push(track.seconds(presented));
        let clock = self.clock_s * i64::from(track.spec.timescale.get());
        let stamp = |ticks: i64| Some(ticks + clock);
        let sample = Sample::new(
            data,
            stamp(decoded),
            stamp(presented),
            Some(track.frame),
            key,
        );
        Some((track.spec.track_id, sample.expect("a sample")))
    }
}

/// The number [`Source::next`] gave `sample`.
pub fn number_of(sample: &Sample) -> usize {
    let number = sample.data.last_chunk::<NUMBER_BYTES>().expect("a number");
    usize::try_from(u64::from_be_bytes(*number)).expect("fits")
}
