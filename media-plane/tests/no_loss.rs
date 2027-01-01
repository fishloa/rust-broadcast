//! A source that loses nothing is served as it is: no break, every sample
//! once, every track where the source has it, and the time that the playlist
//! states is the source's. However far apart its pictures are, however long
//! its sound pauses, and however the two are delivered.
//!
//! And beside it the ordinary losses, each of which is a break that states
//! the time for which no track has media.
#![cfg(feature = "test-support")]

mod rig;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
use media_plane::ingress::ProgramId;
use media_plane::segmenter::audio::AudioFollower;
use media_plane::segmenter::program::ProgramSegmenter;
use media_plane::trunk::{RetentionClass, SegmentCursorItem, SegmentEntry};
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::{Sample, TrackSpec};

use rig::{AudioTrunks, config, trunk};

const TARGET: Duration = Duration::from_secs(4);
/// Of the pictures, of the sound and of another sound.
const SCALES: [i64; 3] = [90_000, 48_000, 44_100];
const START_S: i64 = 20;
const KEY_EVERY_MS: i64 = 2000;
/// A frame of either kind, and what a container's times round off.
const APART_S: f64 = 0.05;

/// How long the samples of a track last, in ticks, one after the other and
/// over again: until the next one, and as stated.
type Lasting = Vec<(i64, i64)>;

fn ms(track: usize, ms: i64) -> i64 {
    ms * SCALES[track] / 1000
}

fn stated(track: usize, lasts_ms: &[i64]) -> Lasting {
    let ticks = lasts_ms.iter().map(|lasts| ms(track, *lasts));
    ticks.map(|ticks| (ticks, ticks)).collect()
}

/// A picture every `every_ms`, each stated to last 40 ms.
fn stated_short(every_ms: i64, count: usize) -> Lasting {
    vec![(ms(0, every_ms), ms(0, 40)); count]
}

fn pictures() -> Vec<(&'static str, Lasting)> {
    let screen = [67, 67, 1000, 67, 133, 2000, 333, 67, 4000, 67, 67, 1000];
    let mut motion = stated(0, &[2000; 5]);
    motion.extend(stated(0, &[40; 250]));
    let mut motion_stated_short = stated_short(2000, 5);
    motion_stated_short.extend(stated_short(40, 250));
    let mut hole = stated(0, &[40; 125]);
    hole.extend(stated(0, &[3000]));
    vec![
        ("25 a second", stated(0, &[40])),
        ("one a second", stated(0, &[1000])),
        ("one a second, stated short", stated_short(1000, 1)),
        ("one in 2 s", stated(0, &[2000])),
        ("slides", stated(0, &[1000, 5000, 2000, 1000, 2000, 5000])),
        ("slides, a long one first", stated(0, &[5000, 1000, 2000])),
        ("a screen", stated(0, &screen)),
        ("motion now and then", motion),
        ("motion now and then, stated short", motion_stated_short),
        ("pictures that rest", hole),
        ("variable", stated(0, &[33, 33, 67, 100, 200, 500])),
    ]
}

fn sounds() -> Vec<(&'static str, Lasting)> {
    let pausing = |frames: usize, pauses_ms: &[i64], stated: bool| {
        let mut all = Vec::new();
        for pause in pauses_ms {
            all.extend(vec![(1024, 1024); frames]);
            let pause = ms(1, *pause);
            all.push((pause, if stated { pause } else { 1024 }));
        }
        all
    };
    vec![
        ("sound", vec![(1024, 1024)]),
        ("HE-AAC", vec![(2048, 2048)]),
        ("sound that pauses", pausing(311, &[5000, 600, 2000], true)),
        (
            "sound that pauses, stated short",
            pausing(287, &[2000, 5000, 600], false),
        ),
    ]
}

/// How a source is delivered.
#[derive(Clone, Copy, Debug)]
struct Delivery {
    /// So many frames of sound come at once, when the next ones start.
    frames: usize,
    sound_late_ms: i64,
    /// Everything of so many milliseconds comes at once.
    batch_ms: i64,
    /// A picture comes with the next one.
    with_the_next: bool,
}

#[derive(Clone)]
struct Arrival {
    track: usize,
    at_us: i64,
    dts: i64,
    /// What the source's clock is off by then, in ticks.
    clock: i64,
    lasts: i64,
    sync: bool,
}

impl Arrival {
    fn source_s(&self) -> f64 {
        self.dts as f64 / SCALES[self.track] as f64 - START_S as f64
    }
}

/// Both tracks for `length_ms`, without what `lost` says of a track and a
/// time in milliseconds.
fn arrivals<const N: usize>(
    tracks: [&Lasting; N],
    length_ms: i64,
    delivery: Delivery,
    lost: impl Fn(usize, i64) -> bool,
) -> Vec<Arrival> {
    let mut all = Vec::new();
    for (track, lasting) in tracks.into_iter().enumerate() {
        let (scale, mut at, mut key) = (SCALES[track], 0, -ms(track, KEY_EVERY_MS));
        let mut of_track = Vec::new();
        for (until_next, lasts) in lasting.iter().cycle() {
            let at_ms = at * 1000 / scale;
            if at_ms >= length_ms {
                break;
            }
            if !lost(track, at_ms) {
                let sync = track > 0 || at >= key + ms(track, KEY_EVERY_MS);
                key = if sync { at } else { key };
                of_track.push(Arrival {
                    track,
                    at_us: at * 1_000_000 / scale,
                    dts: at + START_S * scale,
                    clock: 0,
                    lasts: *lasts,
                    sync,
                });
            }
            at += until_next;
        }
        let own: Vec<(i64, i64)> = of_track.iter().map(|a| (a.at_us, a.dts)).collect();
        for (n, arrival) in of_track.iter_mut().enumerate() {
            let with = match track {
                0 if delivery.with_the_next => n + 1,
                0 => n,
                _ if delivery.frames == 1 => n,
                _ => (n / delivery.frames + 1) * delivery.frames,
            };
            let with = own[with.min(own.len() - 1)];
            // A demultiplexer sees how long a picture lasts by the next one.
            let long_enough = lasting[n % lasting.len()].0 == arrival.lasts;
            if track == 0 && delivery.with_the_next && long_enough && with.1 > arrival.dts {
                arrival.lasts = with.1 - arrival.dts;
            }
            let late_us = if track > 0 {
                delivery.sound_late_ms * 1000
            } else {
                0
            };
            arrival.at_us = (with.0 + late_us).max(0);
            if delivery.batch_ms > 0 {
                let batch_us = delivery.batch_ms * 1000;
                arrival.at_us = (arrival.at_us / batch_us + 1) * batch_us;
            }
        }
        all.extend(of_track);
    }
    all.sort_by_key(|a| (a.at_us, a.dts * 1000 / SCALES[a.track]));
    all
}

/// A sample as it is served.
struct Served {
    track: usize,
    /// Which of the arrivals it is.
    id: usize,
    at_s: f64,
    segment: u32,
}

struct Playlist {
    segments: Vec<SegmentEntry>,
    samples: Vec<Served>,
    /// Of each segment, where the first sample of the leading track is.
    leads_from: Vec<Option<f64>>,
}

fn serve(split: bool, part_target: Duration, arrivals: &[Arrival]) -> Vec<Playlist> {
    let (main, writer) = trunk();
    let (sound, _sound_writer) = trunk();
    let last = arrivals.iter().map(|a| a.track).max().unwrap_or(0);
    writer.set_tracks(specs(last.max(1) + 1));
    let siblings = AudioTrunks(vec![Arc::clone(&sound)]);
    let config = config(split, TARGET, part_target);
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config, &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut playlists = vec![(
        segmenter.init_segment().expect("init"),
        main.subscribe_segments(),
    )];
    let of_sound = segmenter.followers.iter_mut();
    for init in of_sound.filter_map(AudioFollower::take_init) {
        playlists.push((init, sound.subscribe_segments()));
    }
    let mut now = Instant::ZERO;
    for (id, arrival) in arrivals.iter().enumerate() {
        now = Instant::from_micros(arrival.at_us as u64);
        let nal = if arrival.sync { 0x65 } else { 0x41 };
        let data = [&[0, 0, 0, 5, nal], &(id as u32).to_be_bytes()[..]].concat();
        let dts = Some(arrival.dts + arrival.clock);
        let lasts = u32::try_from(arrival.lasts).ok();
        let sample = Sample::new(data, dts, dts, lasts, arrival.sync).expect("a sample");
        let track = TrackId::new(arrival.track as u32 + 1);
        writer.publish(track, RetentionClass::Timed, sample);
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
    }
    segmenter.flush(now);
    let mut out = Vec::new();
    for (index, (init, mut cursor)) in playlists.into_iter().enumerate() {
        let mut playlist = Playlist {
            segments: Vec::new(),
            samples: Vec::new(),
            leads_from: Vec::new(),
        };
        while let Some(item) = cursor.poll() {
            let SegmentCursorItem::Segment(entry) = item else {
                panic!("the test's cursor fell behind");
            };
            let mut leads_from = None;
            if !entry.bytes.is_empty() {
                let whole = [&init[..], &entry.bytes].concat();
                let media = media_from_mp4(&whole, CollectMode::Seekable).expect("served fMP4");
                for of_track in &media.tracks {
                    let track = of_track.spec.track_id.value() as usize - 1;
                    let scale = f64::from(of_track.spec.timescale.get());
                    for sample in &of_track.samples {
                        let dts = sample.timing.and_then(|t| t.dts()).expect("a time");
                        let id = sample.data[5..9].try_into().expect("an id");
                        let at_s = dts as f64 / scale;
                        if track == index {
                            leads_from.get_or_insert(at_s);
                        }
                        let id = u32::from_be_bytes(id) as usize;
                        let segment = entry.sequence_number.value();
                        playlist.samples.push(Served {
                            track,
                            id,
                            at_s,
                            segment,
                        });
                    }
                }
            }
            playlist.leads_from.push(leads_from);
            playlist.segments.push(entry);
        }
        out.push(playlist);
    }
    out
}

fn specs(count: usize) -> Vec<TrackSpec> {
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
    (0..count).map(spec).collect()
}

/// Where each sample stands against its source, from the first sample on, and
/// whether each but `left_out` was served, once.
fn misplaced(playlists: &[Playlist], arrivals: &[Arrival], left_out: usize) -> Option<String> {
    let mut times: BTreeMap<usize, usize> = BTreeMap::new();
    let mut zero_s = None;
    for served in playlists.iter().flat_map(|p| &p.samples) {
        *times.entry(served.id).or_default() += 1;
        let (track, at) = (served.track, arrivals[served.id].source_s());
        let by = served.at_s - at;
        let off = by - *zero_s.get_or_insert(by);
        if off.abs() > APART_S {
            return Some(format!("track {track} is {off:.3} s off at {at:.3} s"));
        }
    }
    let first = arrivals.iter().position(|a| a.track == 0)?;
    let since = arrivals[first].source_s();
    let missing = (first..arrivals.len())
        .filter(|id| arrivals[*id].source_s() >= since && !times.contains_key(id));
    let (missing, twice) = (missing.count(), times.values().filter(|n| **n > 1).count());
    (missing > left_out || twice > 0)
        .then(|| format!("{missing} samples missing, {twice} served twice"))
}

fn deliveries() -> Vec<Delivery> {
    let mut all = Vec::new();
    for with_the_next in [false, true] {
        for (frames, sound_late_ms, batch_ms) in [
            (1, 0, 0),
            (1, 300, 0),
            (3, -300, 0),
            (8, 0, 0),
            (8, 700, 0),
            (16, 300, 0),
            (1, 0, 1000),
            (16, 0, 1000),
            (8, 300, 6000),
        ] {
            all.push(Delivery {
                frames,
                sound_late_ms,
                batch_ms,
                with_the_next,
            });
        }
    }
    all
}

#[test]
fn a_source_that_loses_nothing_is_served_as_it_is() {
    const LENGTH_MS: i64 = 40_000;
    let mut cases = Vec::new();
    for (picture, pictures) in &pictures() {
        let rests = ["pictures that rest", "motion now and then"].contains(picture);
        for (sound, sounds) in &sounds() {
            // A pause in which the pictures rest too, for the first time, and nothing arrives is
            // the same input as the losses below: nobody can tell the two apart.
            if *picture == "pictures that rest" && *sound == "sound that pauses, stated short" {
                continue;
            }
            for delivery in deliveries() {
                let source = Arc::new(arrivals([pictures, sounds], LENGTH_MS, delivery, |_, _| {
                    false
                }));
                for split in [false, true] {
                    for part_ms in [200, 500] {
                        let name =
                            format!("{picture}, {sound}, {delivery:?}, split {split}, {part_ms}");
                        // The first still after moving pictures comes when its time was served
                        // without it, as the last picture before a loss of the pictures does: a
                        // playlist of pictures alone leaves it out.
                        let left_out = usize::from(rests && split && delivery.with_the_next);
                        cases.push((name, split, part_ms, left_out, Arc::clone(&source)));
                    }
                }
            }
        }
    }
    let cases: Vec<_> = cases
        .into_iter()
        .step_by(test_harness::sweep_step(7))
        .collect();
    type Of = (String, bool, u64, usize, Arc<Vec<Arrival>>);
    let check = |(name, split, part_ms, left_out, source): &Of| {
        let playlists = serve(*split, Duration::from_millis(*part_ms), source);
        let of_main = &playlists[0].segments;
        let breaks = of_main.iter().filter(|s| s.discontinuous).count();
        let ends = of_main.last().map_or(0.0, |s| {
            s.timeline_position.as_nanos() as f64 / 1e9 + s.duration.as_secs_f64()
        });
        // The last picture may be stated short, or the sound end after it.
        let lasts = [0, 1].map(|track| {
            let ends = |a: &Arrival| a.source_s() + a.lasts as f64 / SCALES[track] as f64;
            let of_track = source.iter().filter(|a| a.track == track).map(ends);
            of_track.fold(0.0, f64::max)
        });
        let found = if breaks > 0 {
            Some(format!("{breaks} breaks"))
        } else if !(lasts[0] - 0.1..lasts[0].max(lasts[1]) + 0.1).contains(&ends) {
            Some(format!("{ends:.3} s stated for {lasts:.3?} s"))
        } else {
            // Without media beside the pictures, or in a playlist of pictures alone, parts without
            // media stand in segments of their own.
            let apart = *split || of_main.iter().any(|s| s.bytes.is_empty());
            let short = short_segment(of_main).filter(|_| !apart);
            short.or_else(|| misplaced(&playlists, source, *left_out))
        };
        found.map(|found| format!("{found}: {name}"))
    };
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let broken: Vec<String> = std::thread::scope(|scope| {
        let parts = cases.chunks(cases.len().div_ceil(workers));
        let parts = parts.map(|part| scope.spawn(|| part.iter().filter_map(check).collect()));
        let parts: Vec<_> = parts.collect();
        let found = parts.into_iter().map(|p| p.join().expect("a worker"));
        found.flat_map(|part: Vec<String>| part).collect()
    });
    let count = broken.len();
    let of = cases.len();
    let first: Vec<&String> = broken.iter().step_by(count / 20 + 1).collect();
    assert!(broken.is_empty(), "{count} of {of} cases\n{first:#?}");
}

/// A segment that is not the last one and lasts well under the target: many of those leave a player
/// a window of a few seconds.
fn short_segment(segments: &[SegmentEntry]) -> Option<String> {
    let (_, before) = segments.split_last()?;
    let short = before.iter().find(|s| s.duration < TARGET * 3 / 4)?;
    let count = segments.len();
    Some(format!("a segment of {:?} among {count}", short.duration))
}

/// The segment behind a break starts where its first picture is, when the
/// pictures were back with the sound or before it.
fn starts_apart(playlist: &Playlist, returns: [i64; 2]) -> Option<String> {
    let mut segments = playlist.segments.iter().zip(&playlist.leads_from);
    let (behind, first) = segments.find(|(s, _)| s.discontinuous)?;
    let starts = behind.timeline_position.as_nanos() as f64 / 1e9;
    let first = (*first)?;
    let apart = returns[0] <= returns[1] && (first - starts).abs() > 0.0001;
    apart.then(|| format!("a segment at {starts:.4} s has its first picture at {first:.4} s"))
}

/// The losses that players meet: a break is stated, once, with the time for
/// which no track has media, and the segment behind it starts where its first
/// media of the leading track is.
#[test]
fn an_ordinary_loss_is_a_break_with_its_hole() {
    let (pictures, sounds) = (stated(0, &[40]), vec![(1024, 1024)]);
    // From when on and until when each track is lost, in milliseconds, before
    // and behind the hole of both.
    let shapes = [
        ("both", [0, 0], [0, 0]),
        ("the pictures 1.5 s before the sound", [-1500, 0], [0, 0]),
        ("the pictures back 1 s before the sound", [0, 0], [0, 1000]),
        ("the sound back 1 s before the pictures", [0, 0], [1000, 0]),
    ];
    let mut broken = Vec::new();
    for (shape, ends, returns) in shapes {
        for lasts_ms in [2000, 5000, 12_000] {
            for sound_late_ms in [0, 100, 300, 700] {
                for frames in [1, 8] {
                    for with_the_next in [false, true] {
                        for split in [false, true] {
                            let delivery = Delivery {
                                frames,
                                sound_late_ms,
                                batch_ms: 0,
                                with_the_next,
                            };
                            let (from, to) = (9360, 9360 + lasts_ms);
                            let lost = |track: usize, at: i64| {
                                (from + ends[track]..to + returns[track]).contains(&at)
                            };
                            let source = arrivals([&pictures, &sounds], 30_000, delivery, lost);
                            let playlists = serve(split, Duration::from_millis(500), &source);
                            let case =
                                format!("{shape}, {lasts_ms} ms, {delivery:?}, split {split}");
                            // The last picture comes when its time was served without pictures.
                            let left_out = usize::from(split && with_the_next && ends[0] < 0);
                            if let Some(found) = misplaced(&playlists, &source, left_out) {
                                broken.push(format!("{found}: {case}"));
                            }
                            for (index, playlist) in playlists.iter().enumerate() {
                                let holes = playlist.segments.iter().filter_map(|s| s.break_after);
                                let holes: Vec<f64> = holes.map(|h| h.as_secs_f64()).collect();
                                let hole_s = lasts_ms as f64 / 1000.0;
                                let right = |hole: &f64| (hole - hole_s).abs() <= APART_S;
                                if holes.len() != 1 || !holes.iter().all(right) {
                                    broken.push(format!("playlist {index} has {holes:?}: {case}"));
                                }
                            }
                            if let Some(found) = starts_apart(&playlists[0], returns) {
                                broken.push(format!("{found}: {case}"));
                            }
                        }
                    }
                }
            }
        }
    }
    let count = broken.len();
    let first: Vec<&String> = broken.iter().step_by(count / 20 + 1).collect();
    assert!(broken.is_empty(), "{count} findings\n{first:#?}");
}

/// Both are lost and only the sound comes back: it goes on, in segments that
/// hold the sound of their time (but for a packet that came after they
/// closed), and none is a break.
#[test]
fn sound_that_returns_alone_goes_on() {
    let (pictures, sounds) = (stated(0, &[40]), vec![(1024, 1024)]);
    let mut broken = Vec::new();
    for lasts_ms in [2000, 5000] {
        for frames in [1, 8] {
            for split in [false, true] {
                let delivery = Delivery {
                    frames,
                    sound_late_ms: 100,
                    batch_ms: 0,
                    with_the_next: true,
                };
                let lost = |track: usize, at: i64| {
                    (9360..9360 + lasts_ms).contains(&at) || (track == 0 && at >= 9360)
                };
                let source = arrivals([&pictures, &sounds], 30_000, delivery, lost);
                let playlists = serve(split, Duration::from_millis(500), &source);
                let case = format!("{lasts_ms} ms, {frames} frames at once, split {split}");
                if let Some(found) = misplaced(&playlists, &source, 0) {
                    broken.push(format!("{found}: {case}"));
                }
                let of_sound = &playlists[usize::from(split)];
                for segment in &of_sound.segments {
                    let starts = segment.timeline_position.as_nanos() as f64 / 1e9;
                    let ends = starts + segment.duration.as_secs_f64();
                    let number = segment.sequence_number.value();
                    let samples = of_sound.samples.iter().filter(|s| s.segment == number);
                    let outside = |at_s: &f64| !(starts - 0.2..ends + 0.05).contains(at_s);
                    if let Some(at_s) = samples.map(|s| s.at_s).find(outside) {
                        broken.push(format!(
                            "segment {number} from {starts:.3} to {ends:.3} s holds media of \
                             {at_s:.3} s: {case}"
                        ));
                    }
                    if segment.discontinuous {
                        broken.push(format!("segment {number} follows a break: {case}"));
                    }
                }
                let last = of_sound.segments.last().map_or(0.0, |s| {
                    s.timeline_position.as_nanos() as f64 / 1e9 + s.duration.as_secs_f64()
                });
                if (last - 30.0).abs() > 0.1 {
                    broken.push(format!("{last:.3} s stated: {case}"));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
}

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, most: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 33) % most
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize]
    }
}

/// The clocks of `jumps` are off by `by_ms` from `at_ms` of the source on. A demultiplexer that
/// sees how long a picture lasts by the next one sees that too.
fn jumping(mut source: Vec<Arrival>, jumps: &[bool], at_ms: i64, by_ms: i64) -> Vec<Arrival> {
    for arrival in &mut source {
        let behind = arrival.source_s() * 1000.0 >= at_ms as f64 - 0.5;
        if behind && jumps[arrival.track] {
            arrival.clock = by_ms * SCALES[arrival.track] / 1000;
        }
    }
    source
}

/// The source's clock jumps, for all of its tracks or for one: no sample is lost, and every track
/// stays where it is beside the others.
#[test]
fn a_jump_of_the_clock_moves_no_track() {
    let (pictures, sounds) = (stated(0, &[40]), vec![(1024, 1024)]);
    let mut broken = Vec::new();
    for seed in (0..600).step_by(test_harness::sweep_step(3)) {
        let mut dice = Dice(seed);
        let delivery = Delivery {
            frames: dice.of(&[1, 1, 4, 16]),
            sound_late_ms: dice.of(&[0, 0, 100, 300, 700, -200]),
            batch_ms: 0,
            with_the_next: false,
        };
        // Early, before all tracks have been heard often, or late.
        let at_ms = match dice.below(2) {
            0 => 800 + dice.below(2500) as i64,
            _ => 9000 + dice.below(5000) as i64,
        };
        let by_ms = dice.of(&[
            5000,
            -5000,
            9000,
            15_000,
            -15_000,
            100_000,
            -100_000,
            3_600_000,
            -95_443_718,
        ]);
        let count = 2 + dice.below(2) as usize;
        let alone = (dice.below(2) == 0).then(|| dice.below(count as u64) as usize);
        let jumps: Vec<bool> = (0..count)
            .map(|n| alone.is_none_or(|one| one == n))
            .collect();
        let source = match count {
            2 => arrivals([&pictures, &sounds], 30_000, delivery, |_, _| false),
            _ => arrivals([&pictures, &sounds, &sounds], 30_000, delivery, |_, _| {
                false
            }),
        };
        let source = jumping(source, &jumps, at_ms, by_ms);
        for split in [false, true] {
            let playlists = serve(split, Duration::from_millis(500), &source);
            let found = misplaced(&playlists, &source, 0);
            if let Some(found) = found.or(starts_apart(&playlists[0], [0, 0])) {
                broken.push(format!(
                    "{found}: {jumps:?} by {by_ms} at {at_ms} ms, {delivery:?}, split {split}"
                ));
            }
        }
    }
    let count = broken.len();
    let first: Vec<&String> = broken.iter().step_by(count / 20 + 1).collect();
    assert!(broken.is_empty(), "{count} findings\n{first:#?}");
}

/// The encoder starts again on another clock, and its tracks come back one after the other: all of
/// what they send is served, and they are as far apart as before.
#[test]
fn a_restart_keeps_the_tracks_together() {
    let (pictures, sounds) = (stated(0, &[40]), vec![(1024, 1024)]);
    let mut broken = Vec::new();
    for by_ms in [-25_000, 25_000, -100_000] {
        for lasts_ms in [1000, 4000] {
            for returns_ms in [[0, 0], [0, 300], [300, 0], [0, 1200], [1200, 0], [0, 5000]] {
                for (sound_late_ms, split) in [(0, false), (0, true), (300, false), (300, true)] {
                    let delivery = Delivery {
                        frames: 1,
                        sound_late_ms,
                        batch_ms: 0,
                        with_the_next: false,
                    };
                    let lost = |track: usize, at: i64| {
                        (9360..9360 + lasts_ms + returns_ms[track]).contains(&at)
                    };
                    let source = arrivals([&pictures, &sounds], 30_000, delivery, lost);
                    let source = jumping(source, &[true, true], 9360, by_ms);
                    let playlists = serve(split, Duration::from_millis(500), &source);
                    let served: Vec<&Served> = playlists.iter().flat_map(|p| &p.samples).collect();
                    let ends = [0, 1].map(|track| {
                        let last = served.iter().rev().find(|s| s.track == track);
                        last.map_or(0.0, |s| s.at_s - source[s.id].source_s())
                    });
                    let missing = source.len() - served.len();
                    if missing > 0 || (ends[0] - ends[1]).abs() > APART_S {
                        broken.push(format!(
                            "{missing} missing, {ends:.3?} s off: by {by_ms}, {lasts_ms} ms lost, \
                             back {returns_ms:?} later, {delivery:?}, split {split}"
                        ));
                    }
                }
            }
        }
    }
    assert!(broken.is_empty(), "{} findings\n{broken:#?}", broken.len());
}
