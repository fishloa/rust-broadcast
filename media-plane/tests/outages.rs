//! After any outage every track stands where the source has it against the
//! others, and the time that a playlist states is the source's: whichever
//! tracks are lost, whichever ends or returns first, however late the sound
//! comes, through MPEG-TS or not, in one playlist or with the sound in
//! renditions, also when one outage follows another.
#![cfg(feature = "test-support")]

mod rig;
#[path = "rig/wire.rs"]
mod wire;

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use media_plane::ingress::{ProgramId, SessionEvent};
use media_plane::segmenter::audio::AudioFollower;
use media_plane::segmenter::program::{ProgramSegmenter, SegmenterEvent};
use media_plane::trunk::{RetentionClass, SegmentCursorItem, SegmentEntry, Trunk};
use media_plane::ts_session::TsIngestSession;
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::{Sample, TrackSpec};

use rig::{AudioTrunks, config, trunk};

const TARGET: Duration = Duration::from_secs(2);
const PART_TARGET: Duration = Duration::from_millis(500);
/// The pictures, and two sounds.
const SCALES: [i64; 3] = [90_000, 48_000, 44_100];
const FRAMES: [i64; 3] = [3600, 1024, 1024];
const AT_25_FPS: &[i64] = &[3600];
const PICTURE: Duration = Duration::from_millis(40);
/// What the clock takes for jitter, and a frame of either kind.
const APART_S: f64 = 0.13;

/// The tracks in `tracks` have nothing from one time to another.
#[derive(Clone, Copy, Debug)]
struct Outage {
    tracks: [bool; 3],
    from_ms: i64,
    to_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SoundComes {
    EachFrame,
    /// In PES packets of so many frames, each when the next one starts, as a
    /// demuxer hands them on.
    InPackets(i64),
    /// A frame comes with the next one and lasts until it, as FLV has it.
    WithTheNext,
}

#[derive(Clone, Debug)]
struct Case {
    tracks: [bool; 3],
    split: bool,
    /// The source comes through MPEG-TS: a picture lasts until the next one
    /// and comes with it.
    in_ts: bool,
    sound_comes: SoundComes,
    sounds_late_ms: [i64; 2],
    outages: Vec<Outage>,
    length_ms: i64,
    /// The ticks that the pictures last, one after the other.
    pictures: &'static [i64],
    /// What comes from a time on comes so much later, or, for a backlog,
    /// not before then.
    delayed: Option<Delay>,
}

/// How a source delivers after an outage that it has media for.
#[derive(Clone, Copy, Debug)]
enum Delay {
    /// All from the first time on comes later by the second.
    Later(i64, i64),
    /// What is from the first time on comes at the second, at once.
    Backlog(i64, i64),
}

struct Arrival {
    track: usize,
    at_us: i64,
    source_s: f64,
    dts: i64,
    lasts: i64,
    sync: bool,
}

impl Case {
    fn arrivals(&self) -> Vec<Arrival> {
        let mut all = Vec::new();
        for track in (0..3).filter(|track| self.tracks[*track]) {
            let (scale, frame) = (SCALES[track], FRAMES[track]);
            let late_ms = track.checked_sub(1).map_or(0, |n| self.sounds_late_ms[n]);
            let lasts: Vec<i64> = match track {
                0 => self.pictures.to_vec(),
                _ => vec![frame],
            };
            let mut lasts = lasts.into_iter().cycle();
            let mut at = 0;
            let mut key = -scale;
            let frames = std::iter::from_fn(|| {
                let lasts = lasts.next()?;
                let starts = at;
                at += lasts;
                let sync = track > 0 || starts >= key + 2 * scale - 1 || starts == 0;
                if sync {
                    key = starts;
                }
                (starts < self.length_ms * scale / 1000).then_some((starts, lasts, sync))
            });
            let mut of_track: Vec<Arrival> = frames
                .map(|(starts, lasts, sync)| Arrival {
                    track,
                    at_us: starts * 1_000_000 / scale + late_ms * 1000,
                    source_s: starts as f64 / scale as f64,
                    dts: scale + starts,
                    lasts,
                    sync,
                })
                .filter(|a| {
                    let ms = (a.source_s * 1000.0) as i64;
                    let lost = |o: &Outage| o.tracks[track] && (o.from_ms..o.to_ms).contains(&ms);
                    !self.outages.iter().any(lost)
                })
                .collect();
            let sound_comes = if track > 0 {
                self.sound_comes
            } else {
                SoundComes::EachFrame
            };
            if (self.in_ts && track == 0) || sound_comes == SoundComes::WithTheNext {
                for n in 1..of_track.len() {
                    of_track[n - 1].lasts = of_track[n].dts - of_track[n - 1].dts;
                    of_track[n - 1].at_us = (of_track[n].source_s * 1e6) as i64 + late_ms * 1000;
                }
            }
            if let SoundComes::InPackets(frames) = sound_comes {
                let lasts = frame * frames;
                let pes = |a: &Arrival| (a.dts - scale) / lasts;
                let mut next: Option<(i64, i64)> = None;
                let mut released = 0;
                for arrival in of_track.iter_mut().rev() {
                    let (own, at_us) = (pes(arrival), arrival.at_us);
                    released = match next {
                        Some((of, starts_us)) if of != own => starts_us,
                        Some(_) => released,
                        None => at_us,
                    };
                    next = Some((own, at_us));
                    arrival.at_us = released;
                }
            }
            for arrival in &mut of_track {
                match self.delayed {
                    Some(Delay::Later(from_ms, by_ms)) if arrival.at_us >= from_ms * 1000 => {
                        arrival.at_us += by_ms * 1000;
                    }
                    Some(Delay::Backlog(from_ms, at_ms)) if arrival.at_us >= from_ms * 1000 => {
                        arrival.at_us = arrival.at_us.max(at_ms * 1000);
                    }
                    _ => {}
                }
            }
            all.extend(of_track);
        }
        all.sort_by_key(|a| a.at_us);
        all
    }

    /// An outage of everything that is shorter than a part is no break, and
    /// its time is not stated.
    fn not_stated_s(&self) -> f64 {
        let of_all = self.outages.iter().filter(|o| o.tracks == ALL);
        let lasts = of_all.map(|o| (o.to_ms - o.from_ms) as f64 / 1000.0);
        lasts.filter(|s| *s <= PART_TARGET.as_secs_f64()).sum()
    }

    /// The longest loss of the leading track of up to four times an earlier
    /// one: it is taken for a still picture, which one part states (#5408).
    fn rests_s(&self) -> f64 {
        let lead = self.tracks.iter().position(|has| *has).expect("a track");
        let of_lead = self.outages.iter().filter(|o| o.tracks[lead]);
        let lasts_ms: Vec<i64> = of_lead.map(|o| o.to_ms - o.from_ms).collect();
        let earlier = |n: usize| lasts_ms[..n].iter().max().copied().unwrap_or(0);
        let usual = lasts_ms.iter().enumerate();
        let usual = usual.filter(|(n, ms)| **ms <= 4 * earlier(*n));
        usual.map(|(_, ms)| *ms as f64 / 1000.0).fold(0.0, f64::max)
    }

    fn check(&self) -> Vec<String> {
        self.check_served(&self.arrivals())
    }

    fn check_served(&self, arrivals: &[Arrival]) -> Vec<String> {
        let (playlists, part_target, reported) = self.serve(arrivals);
        let mut broken = Vec::new();
        let mut moved: [Option<f64>; 3] = [None; 3];
        let mut served = [0; 3];
        let mut first_served = [u32::MAX; 3];
        for (index, playlist) in playlists.iter().enumerate() {
            let mut in_playlist = [false; 3];
            let mut stood: [Option<f64>; 3] = [None; 3];
            for segment in &playlist.segments {
                let mut place = segment.entry.timeline_position.as_nanos() as f64 / 1e9;
                for (n, part) in segment.parts.iter().enumerate() {
                    let lasts = part.lasts.as_secs_f64();
                    let last = n + 1 == segment.parts.len();
                    let short = lasts < 0.85 * part_target.as_secs_f64() - 1e-6;
                    if index == 0 && !last && !part.independent && !part.tracks.is_empty() && short
                    {
                        broken.push(format!("a part of {lasts:.3} s"));
                    }
                    // A picture beside the loss is in the part too.
                    let still = Duration::from_secs_f64(self.rests_s()) + PICTURE;
                    if part.lasts > part_target.max(still) + Duration::from_millis(13) {
                        broken.push(format!("a part of {lasts:.3} s"));
                    }
                    for (track, samples) in &part.tracks {
                        in_playlist[*track] = true;
                        served[*track] += samples.len();
                        let ids = samples.iter().map(|(id, _)| *id);
                        first_served[*track] = ids.fold(first_served[*track], u32::min);
                        let by = samples
                            .iter()
                            .map(|(id, starts)| starts - arrivals[*id as usize].source_s);
                        for by in by {
                            let before = stood[*track].replace(by).unwrap_or(by);
                            if (by - before).abs() > APART_S + self.not_stated_s() {
                                broken.push(format!("track {track} moves by {:.3} s", by - before));
                            }
                            moved[*track] = Some(by);
                        }
                    }
                    if let Some((_, starts)) = part.tracks.first().and_then(|(_, s)| s.first()) {
                        playlist_ends_apart(&mut broken, index, segment, starts - place, playlist);
                    }
                    place += lasts;
                }
            }
            let of_playlist = || arrivals.iter().filter(|a| in_playlist[a.track]);
            let first = of_playlist().map(|a| a.source_s).fold(f64::MAX, f64::min);
            let ends_s = |a: &Arrival| a.source_s + a.lasts as f64 / SCALES[a.track] as f64;
            let last = of_playlist().map(ends_s).fold(0.0, f64::max);
            let ends = playlist.segments.last().map_or(0.0, |s| {
                let starts = s.entry.timeline_position.as_nanos() as f64 / 1e9;
                starts + s.entry.duration.as_secs_f64()
            });
            let source = last - first;
            if ends - source > 0.2 || source - ends > 0.2 + self.not_stated_s() {
                broken.push(format!(
                    "playlist {index} states {ends:.3} s for {source:.3} s"
                ));
            }
        }
        for track in (0..3).filter(|track| moved[*track].is_some()) {
            let since_start = &arrivals[first_served[track] as usize..];
            let came = since_start.iter().filter(|a| a.track == track).count();
            if served[track] < came && !reported {
                let lost = came - served[track];
                broken.push(format!("{lost} samples of track {track} are missing"));
            }
        }
        let tracks: Vec<(usize, f64)> = (0..3).filter_map(|n| Some((n, moved[n]?))).collect();
        for (track, by) in &tracks {
            let apart = by - tracks[0].1;
            if apart.abs() > APART_S {
                let first = tracks[0].0;
                broken.push(format!("track {track} is {apart:.3} s off against {first}"));
            }
        }
        broken
    }

    /// The playlists, the longest part target that the segmenter announced
    /// (whole pictures), and whether it reported samples that it left out.
    fn serve(&self, arrivals: &[Arrival]) -> (Vec<Playlist>, Duration, bool) {
        let (main, writer) = trunk();
        let sounds = [trunk(), trunk()];
        writer.set_tracks(specs(self.tracks));
        let siblings = AudioTrunks(sounds.iter().map(|(trunk, _)| Arc::clone(trunk)).collect());
        let mut configured = config(false, TARGET, PART_TARGET);
        let split = self.split && self.tracks[0];
        if split {
            let sounds = u32::from(self.tracks[1]) + u32::from(self.tracks[2]);
            let of = transmux::audio_profile::AudioTrackSelector::Index;
            configured = configured.with_audio_rendition_sources((0..sounds).map(of).collect());
        }
        let mut cursors = vec![(Arc::clone(&main), main.subscribe_segments())];
        let (segmenter, _) =
            ProgramSegmenter::try_new_with_siblings(&main, configured, &siblings, Instant::ZERO);
        let mut segmenter = segmenter.expect("a segmenter");
        let mut inits = vec![segmenter.init_segment().expect("init")];
        for (follower, (trunk, _)) in segmenter.followers.iter_mut().zip(&sounds) {
            inits.extend(AudioFollower::take_init(follower));
            cursors.push((Arc::clone(trunk), trunk.subscribe_segments()));
        }
        let mut playlists: Vec<Playlist> = inits.into_iter().map(Playlist::new).collect();
        let mut now = Instant::ZERO;
        let mut part_target = PART_TARGET;
        let mut reported = false;
        for (id, arrival) in arrivals.iter().enumerate() {
            now = Instant::from_micros(arrival.at_us as u64);
            let id = (id as u32).to_be_bytes();
            let nal = if arrival.sync { 0x65 } else { 0x41 };
            let data = [&[0, 0, 0, 5, nal], &id[..]].concat();
            let (dts, lasts) = (Some(arrival.dts), u32::try_from(arrival.lasts).ok());
            let sample = Sample::new(data, dts, dts, lasts, arrival.sync).expect("a sample");
            let track = TrackId::new(arrival.track as u32 + 1);
            writer.publish(track, RetentionClass::Timed, sample);
            let mut events = Vec::new();
            segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
            for event in events {
                match event {
                    SegmenterEvent::PartTarget(target) => part_target = part_target.max(target),
                    SegmenterEvent::Damage(damage) => {
                        reported |= damage.kind() == DamageKind::MediaUnitDropped;
                    }
                    _ => {}
                }
            }
        }
        segmenter.flush(now);
        for (playlist, (trunk, mut cursor)) in playlists.iter_mut().zip(cursors) {
            while let Some(item) = cursor.poll() {
                let SegmentCursorItem::Segment(entry) = item else {
                    panic!("the test's cursor fell behind");
                };
                playlist.close(&trunk, entry);
            }
        }
        (playlists, part_target, reported)
    }
}

/// At its end a playlist has its media where it puts it.
fn playlist_ends_apart(
    broken: &mut Vec<String>,
    index: usize,
    segment: &Segment,
    off_s: f64,
    playlist: &Playlist,
) {
    let last = playlist.segments.len().saturating_sub(2);
    let of_the_last = playlist.segments[last..]
        .iter()
        .any(|s| s.entry.sequence_number == segment.entry.sequence_number);
    if of_the_last && off_s.abs() > PART_TARGET.as_secs_f64() + APART_S {
        broken.push(format!("playlist {index} ends {off_s:.3} s off its media"));
    }
}

struct Part {
    lasts: Duration,
    independent: bool,
    /// Of each track the samples, and where each starts, in seconds.
    tracks: Vec<(usize, Vec<(u32, f64)>)>,
}

struct Segment {
    entry: SegmentEntry,
    parts: Vec<Part>,
}

struct Playlist {
    init: Vec<u8>,
    segments: Vec<Segment>,
}

impl Playlist {
    fn new(init: Vec<u8>) -> Self {
        Self {
            init,
            segments: Vec::new(),
        }
    }

    fn close(&mut self, trunk: &Trunk, entry: SegmentEntry) {
        let parts = trunk.parts_in_segment(entry.sequence_number);
        let parts = parts.iter().map(|part| Part {
            lasts: part.duration,
            independent: part.independent,
            tracks: self.samples(&part.bytes),
        });
        let parts = parts.collect();
        self.segments.push(Segment { entry, parts });
    }

    fn samples(&self, bytes: &[u8]) -> Vec<(usize, Vec<(u32, f64)>)> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let whole = [&self.init[..], bytes].concat();
        let media = media_from_mp4(&whole, CollectMode::Seekable).expect("served fMP4");
        let of_track = |t: &test_harness::collect::CollectedTrack| {
            let scale = f64::from(t.spec.timescale.get());
            let sample = |sample: &Sample| {
                let dts = sample.timing.and_then(|t| t.dts()).expect("a time");
                let id = sample.data[5..9].try_into().expect("an id");
                (u32::from_be_bytes(id), dts as f64 / scale)
            };
            let track = t.spec.track_id.value() as usize - 1;
            (track, t.samples.iter().map(sample).collect())
        };
        let with_samples = media.tracks.iter().filter(|t| !t.samples.is_empty());
        with_samples.map(of_track).collect()
    }
}

fn specs(tracks: [bool; 3]) -> Vec<TrackSpec> {
    let capture = test_harness::collect::fixture_track_specs("ts/h264-aac-40s.ts");
    let spec = |track: usize| {
        let of_kind = capture
            .iter()
            .find(|spec| spec.config.is_video() == (track == 0));
        let mut spec = of_kind.expect("a track of each kind").clone();
        spec.track_id = TrackId::new(track as u32 + 1);
        spec.timescale = Timescale::try_new(SCALES[track] as u32).expect("non-zero");
        spec
    };
    (0..3).filter(|track| tracks[*track]).map(spec).collect()
}

const PICTURES: [bool; 3] = [true, false, false];
const SOUNDS: [bool; 3] = [false, true, true];
const ALL: [bool; 3] = [true; 3];

fn outage(tracks: [bool; 3], from_ms: i64, to_ms: i64) -> Outage {
    Outage {
        tracks,
        from_ms,
        to_ms,
    }
}

/// How many cases of a sweep run by default: every case is `1`, and the
/// whole sweep runs under `RUST_BROADCAST_SOAK=1`.
const SWEEP_STRIDE: usize = 5;

fn sweep_stride() -> usize {
    if test_fixtures::process::browser::long_runs_enabled() {
        1
    } else {
        SWEEP_STRIDE
    }
}

/// `cases` thinned to every `stride`-th, one after the other.
fn swept(cases: Vec<Case>, stride: usize) -> Vec<Case> {
    cases.into_iter().step_by(stride).collect()
}

fn assert_none_broken(cases: impl Iterator<Item = Case>) {
    let mut broken = Vec::new();
    let delivered = |case: Case| {
        [
            SoundComes::EachFrame,
            SoundComes::InPackets(1),
            SoundComes::InPackets(4),
            SoundComes::InPackets(8),
            SoundComes::WithTheNext,
        ]
        .map(|sound_comes| Case {
            sound_comes,
            ..case.clone()
        })
    };
    for case in cases.flat_map(delivered) {
        let found = case.check();
        if let Some(first) = found.first() {
            broken.push(format!("{first} ({} in all): {case:?}", found.len()));
        }
    }
    let count = broken.len();
    broken.truncate(4000);
    assert!(broken.is_empty(), "{count} cases\n{}", broken.join("\n"));
}

/// The pictures are lost `lead_ms` before the sound (after it, when below
/// zero), and the sound returns `back_ms` after them.
#[test]
fn tracks_that_end_and_return_apart() {
    let mut cases = Vec::new();
    for lead_ms in [-3000, -1000, -300, 0, 500, 1500, 3000] {
        for back_ms in [-600, 0, 600] {
            for late_ms in [0, 100, 300] {
                for (split, in_ts) in [(false, false), (false, true), (true, false), (true, true)] {
                    let pictures_from = 6000 - lead_ms.min(0);
                    let sound_from = 6000 + lead_ms.max(0);
                    let to = pictures_from.max(sound_from) + 3000;
                    cases.push(Case {
                        tracks: [true, true, false],
                        split,
                        in_ts,
                        sound_comes: SoundComes::EachFrame,
                        sounds_late_ms: [late_ms, 0],
                        outages: vec![
                            outage(PICTURES, pictures_from, to),
                            outage(SOUNDS, sound_from, to + back_ms),
                        ],
                        length_ms: 17_000,
                        pictures: AT_25_FPS,
                        delayed: None,
                    });
                }
            }
        }
    }
    assert_none_broken(swept(cases, sweep_stride()).into_iter());
}

/// Everything is lost, the tracks end within a few frames of each other, and
/// the sound returns before the pictures or after them.
#[test]
fn tracks_that_end_within_a_few_frames_of_each_other() {
    let mut cases = Vec::new();
    for lead_ms in [-150, -93, -45, -25, 0, 25, 45, 93, 150] {
        for back_ms in [-1000, -300, 300, 1000, 3000] {
            for late_ms in [0, 20, 100] {
                for (split, in_ts) in [(false, false), (false, true), (true, false), (true, true)] {
                    let to = 10_000 + (-back_ms).max(0);
                    cases.push(Case {
                        tracks: [true, true, false],
                        split,
                        in_ts,
                        sound_comes: SoundComes::EachFrame,
                        sounds_late_ms: [late_ms, 0],
                        outages: vec![
                            outage(PICTURES, 6000 - lead_ms.min(0), to),
                            outage(SOUNDS, 6000 + lead_ms.max(0), to + back_ms),
                        ],
                        length_ms: 18_000,
                        pictures: AT_25_FPS,
                        delayed: None,
                    });
                }
            }
        }
    }
    assert_none_broken(swept(cases, sweep_stride()).into_iter());
}

/// Everything is lost and comes back, one track a few milliseconds before the
/// other: no sample stands on the wrong side of the break.
#[test]
fn tracks_that_return_within_a_frame_of_each_other() {
    let mut cases = Vec::new();
    for tracks in [ALL, [true, true, false]] {
        for back_ms in [-45, -25, -12, 0, 12, 25, 45] {
            for lasts_ms in [1300, 11_900] {
                for (split, in_ts) in [(false, false), (false, true), (true, false), (true, true)] {
                    let to = 5000 + lasts_ms;
                    cases.push(Case {
                        tracks,
                        split,
                        in_ts,
                        sound_comes: SoundComes::EachFrame,
                        sounds_late_ms: [0, 0],
                        outages: vec![
                            outage(PICTURES, 5000, to),
                            outage(SOUNDS, 5000, to + back_ms),
                        ],
                        length_ms: to + 5000,
                        pictures: AT_25_FPS,
                        delayed: None,
                    });
                }
            }
        }
    }
    assert_none_broken(cases.into_iter());
}

/// An outage of everything, then one of some of the tracks: all are on one
/// timeline again after the first.
#[test]
fn a_second_outage_of_some_tracks() {
    let mut cases = Vec::new();
    for tracks in [ALL, [true, true, false], SOUNDS] {
        for first_ms in [0, 480, 2000] {
            for second in [[true, true, false], [true, false, true], PICTURES, SOUNDS] {
                for late_ms in [[0, 0], [20, 20], [300, 100], [0, 700]] {
                    for (split, in_ts) in [(false, true), (true, true), (true, false)] {
                        cases.push(Case {
                            tracks,
                            split,
                            in_ts,
                            sound_comes: SoundComes::EachFrame,
                            sounds_late_ms: late_ms,
                            outages: vec![
                                outage(ALL, 3400, 3400 + first_ms),
                                outage(second, 9000, 10_200),
                            ],
                            length_ms: 14_000,
                            pictures: AT_25_FPS,
                            delayed: None,
                        });
                    }
                }
            }
        }
    }
    assert_none_broken(swept(cases, sweep_stride()).into_iter());
}

/// Everything is lost, and soon after that again for a shorter time, the
/// pictures or the sound first.
#[test]
fn a_shorter_outage_soon_after_the_first() {
    let mut cases = Vec::new();
    for first_ms in [1300, 3000] {
        for between_ms in [1500, 3000] {
            for lead_ms in [-1500, -300, 0, 300, 1500] {
                for lasts_ms in [700, 1500] {
                    for (split, in_ts) in
                        [(false, false), (false, true), (true, false), (true, true)]
                    {
                        let second = 6100 + first_ms + between_ms;
                        let both = second + i64::abs(lead_ms);
                        let to = both + lasts_ms;
                        cases.push(Case {
                            tracks: [true, true, false],
                            split,
                            in_ts,
                            sound_comes: SoundComes::EachFrame,
                            sounds_late_ms: [200, 0],
                            outages: vec![
                                outage(ALL, 6100, 6100 + first_ms),
                                outage(PICTURES, second - lead_ms.min(0), to),
                                outage(SOUNDS, second + lead_ms.max(0), to),
                            ],
                            length_ms: to + 6000,
                            pictures: AT_25_FPS,
                            delayed: None,
                        });
                    }
                }
            }
        }
    }
    assert_none_broken(swept(cases, sweep_stride()).into_iter());
}

/// An outage of everything beside pictures that come slower than the sound
/// goes on, or each after another time.
#[test]
fn slow_and_uneven_pictures() {
    let mut cases = Vec::new();
    for pictures in [&[18_000][..], &[11_250], &[3600, 7200, 14_400, 3000]] {
        for lasts_ms in [1300, 6000] {
            for sounds in [false, true] {
                for (split, in_ts) in [(false, false), (false, true), (true, false), (true, true)] {
                    cases.push(Case {
                        tracks: [true, true, sounds],
                        split,
                        in_ts,
                        sound_comes: SoundComes::EachFrame,
                        sounds_late_ms: [0, 100],
                        outages: vec![outage(ALL, 6000, 6000 + lasts_ms)],
                        length_ms: 13_000 + lasts_ms,
                        pictures,
                        delayed: None,
                    });
                }
            }
        }
    }
    assert_none_broken(cases.into_iter());
}

/// After the outage the source delivers late, for a while or from then on:
/// the time that the break states is the one without media.
#[test]
fn a_source_that_delivers_late_after_the_outage() {
    let mut cases = Vec::new();
    for lasts_ms in [1300, 6000] {
        let back = 6000 + lasts_ms;
        for delay in [
            Delay::Later(back, 1000),
            Delay::Later(back, 2000),
            Delay::Backlog(back, back + 1500),
            Delay::Backlog(back, back + 4000),
        ] {
            for (split, in_ts) in [(false, false), (false, true), (true, false), (true, true)] {
                cases.push(Case {
                    tracks: [true, true, false],
                    split,
                    in_ts,
                    sound_comes: SoundComes::EachFrame,
                    sounds_late_ms: [0, 0],
                    outages: vec![outage(ALL, 6000, back)],
                    length_ms: back + 7000,
                    pictures: AT_25_FPS,
                    delayed: Some(delay),
                });
            }
        }
    }
    assert_none_broken(cases.into_iter());
}

/// What the ingest session of a transport stream hands on, and when: the
/// sound in the packets of the file, the last one before an outage behind it.
fn arrivals_from(ts: &[u8]) -> Vec<Arrival> {
    let limits = test_harness::collect::ts_limits();
    let limits = media_plane::ts_session::test_support::session_limits(limits);
    let mut session = TsIngestSession::new(limits);
    let mut tracks = Vec::new();
    let mut out = Vec::new();
    let mut zero_s = None;
    for (at_s, datagram) in wire::sent_at(ts) {
        let at_us = (at_s * 1e6) as i64;
        let now = Instant::from_micros(at_us as u64);
        session.feed(datagram, now).expect("feed");
        while let Some(event) = session.poll() {
            match event {
                SessionEvent::NewProgram { tracks: found, .. } => tracks = found,
                SessionEvent::Sample {
                    track_id, sample, ..
                } => {
                    let spec = tracks.iter().find(|t| t.track_id == track_id);
                    let spec = spec.expect("a track");
                    let track = if spec.config.is_video() { 0 } else { 2 };
                    let from = f64::from(spec.timescale.get());
                    let timing = sample.timing.expect("a time");
                    let source_s = timing.dts().expect("a decode time") as f64 / from;
                    let lasts = f64::from(timing.duration().unwrap_or(0)) / from;
                    let zero_s = *zero_s.get_or_insert(source_s);
                    let scale = SCALES[track] as f64;
                    out.push(Arrival {
                        track,
                        at_us,
                        source_s: source_s - zero_s,
                        dts: (source_s * scale).round() as i64,
                        lasts: (lasts * scale).round() as i64,
                        sync: sample.flags.is_sync,
                    });
                }
                _ => {}
            }
        }
    }
    out
}

/// Packets lost on the way of a real stream, the tracks at different times.
#[test]
fn outages_of_a_transport_stream() {
    let ts = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut broken = Vec::new();
    for from_ms in [12_000, 12_470, 12_930, 13_310] {
        for (picture_ms, sound_ms) in [
            (4000, 4000),
            (4000, 4300),
            (4000, 5000),
            (4000, 7000),
            (5000, 4000),
            (1300, 1300),
        ] {
            for split in [false, true] {
                let case = Case {
                    tracks: [true, false, true],
                    split,
                    in_ts: true,
                    sound_comes: SoundComes::EachFrame,
                    sounds_late_ms: [0, 0],
                    outages: vec![
                        outage(PICTURES, from_ms, from_ms + picture_ms),
                        outage(SOUNDS, from_ms, from_ms + sound_ms),
                    ],
                    length_ms: 0,
                    pictures: AT_25_FPS,
                    delayed: None,
                };
                let lost = |is_video: bool, now_s: f64| {
                    let of = &case.outages[usize::from(!is_video)];
                    (of.from_ms..of.to_ms).contains(&((now_s * 1000.0) as i64))
                };
                let arrivals = arrivals_from(&wire::without(&ts, lost));
                assert!(arrivals.len() > 1000, "samples");
                let found = case.check_served(&arrivals);
                if let Some(first) = found.first() {
                    broken.push(format!("{first} ({} in all): {case:?}", found.len()));
                }
            }
        }
    }
    let count = broken.len();
    assert!(broken.is_empty(), "{count} cases\n{}", broken.join("\n"));
}

/// An outage before the first segment has closed. (The segmenter knows a
/// picture that lasts too long once it has seen a few.)
#[test]
fn an_outage_at_the_start() {
    let mut cases = Vec::new();
    for lost in [PICTURES, ALL] {
        for from_ms in [400, 900] {
            for (split, in_ts) in [(false, true), (true, true), (true, false)] {
                cases.push(Case {
                    tracks: [true, true, false],
                    split,
                    in_ts,
                    sound_comes: SoundComes::EachFrame,
                    sounds_late_ms: [100, 0],
                    outages: vec![outage(lost, from_ms, from_ms + 3000)],
                    length_ms: 9000,
                    pictures: AT_25_FPS,
                    delayed: None,
                });
            }
        }
    }
    assert_none_broken(cases.into_iter());
}
