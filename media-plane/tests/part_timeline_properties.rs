//! What a playlist states holds whatever the source does: a loss of the
//! video, of the sound or of both, a picture held through the loss, video
//! that comes late, a source that ends in the middle of it, in one playlist
//! and with the sound in a rendition of its own, starting at every picture
//! of a segment (RFC 8216bis sections 4.4.4.1 and 4.4.4.9;
//! `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`). #5310.
#![cfg(feature = "test-support")]

mod rig;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
use media_plane::ids::SegmentSeq;
use media_plane::ingress::ProgramId;
use media_plane::segmenter::audio::AudioFollower;
use media_plane::segmenter::program::{ProgramSegmenter, SegmenterConfig, SegmenterEvent};
use media_plane::trunk::{RetentionClass, SegmentCursor, SegmentCursorItem, SegmentEntry, Trunk};
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::{Sample, TrackSpec};

use rig::{AudioTrunks, config, trunk};

const TARGET: Duration = Duration::from_secs(1);
const PART_TARGET: Duration = Duration::from_millis(250);
const VIDEO_SCALE: i64 = 90_000;
const AUDIO_SCALE: i64 = 48_000;
const PICTURE_MS: i64 = 40;
const AUDIO_FRAME: i64 = 1024;
const LENGTH_MS: i64 = 16_000;
const FIRST_LOSS_MS: i64 = 8000;
const SOON_AFTER_MS: i64 = 520;
const SOUND_FIRST: Duration = Duration::from_millis(20);
/// How many positions a sweep takes by default: every one is `1`, and all of
/// them run under `RUST_BROADCAST_SOAK=1`.
const SWEEP_STRIDE: usize = 4;

/// How many cases of the per-position sweep run by default.
const POSITION_STRIDE: usize = 3;

fn sweep_stride() -> usize {
    if test_fixtures::process::browser::long_runs_enabled() {
        1
    } else {
        SWEEP_STRIDE
    }
}

const VIDEO: TrackId = TrackId::new(1);
const SOUND: TrackId = TrackId::new(2);

/// One sample of the source and when it arrives.
#[derive(Clone)]
struct Arrival {
    at_ms: i64,
    video: bool,
    dts: i64,
    duration: u32,
    sync: bool,
}

impl Arrival {
    /// Media that says which of the source's samples it is.
    fn data(&self, id: usize) -> Vec<u8> {
        let nal = if self.sync { 0x65 } else { 0x41 };
        [&[0, 0, 0, 5, nal], &(id as u32).to_be_bytes()[..]].concat()
    }

    fn sample(&self, id: usize) -> Sample {
        let dts = Some(self.dts);
        Sample::new(self.data(id), dts, dts, Some(self.duration), self.sync).expect("a sample")
    }
}

/// Pictures of 40 ms with a key frame every `gop`, and AAC frames that
/// arrive `sound_lag_ms` after their time, for `length_ms`.
fn source(length_ms: i64, gop: i64, sound_lag_ms: i64) -> Vec<Arrival> {
    source_of(
        PICTURE_MS * VIDEO_SCALE / 1000,
        length_ms,
        gop,
        sound_lag_ms,
    )
}

/// [`source`] with pictures of `picture` ticks.
fn source_of(picture: i64, length_ms: i64, gop: i64, sound_lag_ms: i64) -> Vec<Arrival> {
    let pictures = (0..length_ms * VIDEO_SCALE / 1000 / picture).map(|n| Arrival {
        at_ms: n * picture * 1000 / VIDEO_SCALE,
        video: true,
        dts: VIDEO_SCALE + n * picture,
        duration: picture as u32,
        sync: n % gop == 0,
    });
    let starts_within = |n: &i64| n * AUDIO_FRAME * 1000 / AUDIO_SCALE < length_ms;
    let frames = (0..).take_while(starts_within).map(|n| Arrival {
        at_ms: n * AUDIO_FRAME * 1000 / AUDIO_SCALE + sound_lag_ms,
        video: false,
        dts: AUDIO_SCALE + n * AUDIO_FRAME,
        duration: AUDIO_FRAME as u32,
        sync: true,
    });
    let mut all: Vec<Arrival> = pictures.chain(frames).collect();
    all.sort_by_key(|a| a.at_ms);
    all
}

fn lose(source: &[Arrival], video: bool, from_ms: i64, to_ms: i64) -> Vec<Arrival> {
    let lost = |a: &Arrival| a.video == video && (from_ms..to_ms).contains(&a.at_ms);
    source.iter().filter(|a| !lost(a)).cloned().collect()
}

/// The video of `from_ms..to_ms` arrives at `to_ms`, all at once and in order.
fn delay_video(source: &[Arrival], from_ms: i64, to_ms: i64) -> Vec<Arrival> {
    let mut out = source.to_vec();
    let mut last = i64::MIN;
    for a in out.iter_mut().filter(|a| a.video) {
        if (from_ms..to_ms).contains(&a.at_ms) {
            a.at_ms = to_ms;
        }
        a.at_ms = a.at_ms.max(last);
        last = a.at_ms;
    }
    out.sort_by_key(|a| a.at_ms);
    out
}

/// The picture at `from_ms` lasts until `to_ms`; no other comes meanwhile.
fn hold_picture(source: &[Arrival], from_ms: i64, to_ms: i64) -> Vec<Arrival> {
    let mut out = lose(source, true, from_ms + 1, to_ms);
    for a in out.iter_mut().filter(|a| a.video && a.at_ms == from_ms) {
        a.duration = ((to_ms - from_ms) * VIDEO_SCALE / 1000) as u32;
    }
    out
}

fn specs() -> Vec<TrackSpec> {
    let capture = test_harness::collect::fixture_track_specs("ts/h264-aac-40s.ts");
    let of = |video: bool| {
        let track = capture.iter().find(|spec| spec.config.is_video() == video);
        track.expect("a track of each kind").clone()
    };
    let (mut video, mut sound) = (of(true), of(false));
    video.track_id = VIDEO;
    video.timescale = Timescale::try_new(VIDEO_SCALE as u32).expect("non-zero");
    sound.track_id = SOUND;
    sound.timescale = Timescale::try_new(AUDIO_SCALE as u32).expect("non-zero");
    vec![video, sound]
}

/// What one track has in a part: which of the source's samples, where the
/// first starts and where the last ends, in seconds.
#[derive(Clone)]
struct InPart {
    video: bool,
    samples: Vec<u32>,
    starts: f64,
    ends: f64,
}

#[derive(Clone)]
struct Part {
    index: u32,
    duration: Duration,
    bytes: Vec<u8>,
    tracks: Vec<InPart>,
}

struct Segment {
    number: u32,
    /// Where it starts on the trunk's timeline.
    starts: Duration,
    duration: Duration,
    discontinuous: bool,
    bytes: Vec<u8>,
    parts: Vec<Part>,
}

/// One playlist as it was served, and what was seen of it while it was built.
#[derive(Default)]
struct Playlist {
    segments: Vec<Segment>,
    /// Every part that was ever listed: segment number and part index.
    listed: BTreeSet<(u32, u32)>,
    /// The parts whose media has been taken apart.
    listed_parts: BTreeMap<(u32, u32), Part>,
    /// The longest part target the segmenter announced.
    part_target: Duration,
}

fn tracks_in(bytes: &[u8], init: &[u8]) -> Vec<InPart> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let media =
        media_from_mp4(&[init, bytes].concat(), CollectMode::Seekable).expect("served fMP4");
    let in_part = |track: &test_harness::collect::CollectedTrack| {
        let scale = f64::from(track.spec.timescale.get());
        let dts = |s: &Sample| s.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / scale;
        let lasts =
            |s: &Sample| f64::from(s.timing.and_then(|t| t.duration()).unwrap_or(0)) / scale;
        let first = track.samples.first()?;
        let last = track.samples.last()?;
        let id = |s: &Sample| u32::from_be_bytes([s.data[5], s.data[6], s.data[7], s.data[8]]);
        Some(InPart {
            video: track.spec.config.is_video(),
            samples: track.samples.iter().map(id).collect(),
            starts: dts(first),
            ends: dts(last) + lasts(last),
        })
    };
    media.tracks.iter().filter_map(in_part).collect()
}

impl Playlist {
    fn observe(&mut self, trunk: &Trunk, cursor: &mut SegmentCursor, init: &[u8]) {
        let mut closed = Vec::new();
        while let Some(item) = cursor.poll() {
            let SegmentCursorItem::Segment(entry) = item else {
                panic!("the test's cursor fell behind");
            };
            closed.push(entry);
        }
        for entry in closed {
            let number = entry.sequence_number.value();
            let held: BTreeMap<u32, _> = trunk
                .parts_in_segment(entry.sequence_number)
                .into_iter()
                .map(|part| (part.part_index.value(), part))
                .collect();
            for index in held.keys() {
                self.listed.insert((number, *index));
            }
            let listed: Vec<u32> = self
                .listed
                .range((number, 0)..=(number, u32::MAX))
                .map(|(_, index)| *index)
                .collect();
            for index in &listed {
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    self.listed_parts.entry((number, *index))
                {
                    let Some(p) = held.get(index) else {
                        continue;
                    };
                    slot.insert(Part {
                        index: p.part_index.value(),
                        duration: p.duration,
                        bytes: p.bytes.to_vec(),
                        tracks: tracks_in(&p.bytes, init),
                    });
                }
            }
            let parts = listed
                .iter()
                .filter_map(|index| self.listed_parts.get(&(number, *index)))
                .cloned()
                .collect();
            self.segments.push(Segment {
                number,
                starts: Duration::from_nanos(entry.timeline_position.as_nanos()),
                duration: entry.duration,
                discontinuous: entry.discontinuous,
                bytes: entry.bytes.to_vec(),
                parts,
            });
        }
        if let Some(number) = trunk.open_segment().map(|s| s.value()) {
            for part in trunk.parts_in_segment(SegmentSeq::new(number)) {
                self.listed.insert((number, part.part_index.value()));
            }
        }
    }
}

struct Served {
    main: Playlist,
    /// The sound's own playlist, with separate audio.
    rendition: Option<Playlist>,
}

impl Served {
    fn playlists(&self) -> impl Iterator<Item = &Playlist> {
        core::iter::once(&self.main).chain(&self.rendition)
    }
}

fn serve(split: bool, arrivals: &[Arrival]) -> Served {
    serve_as(config(split, TARGET, PART_TARGET), arrivals)
}

fn serve_as(config: SegmenterConfig, arrivals: &[Arrival]) -> Served {
    let part_target = config.part_target;
    let (main, writer) = trunk();
    let (sound, _sound_writer) = trunk();
    writer.set_tracks(specs());
    let siblings = AudioTrunks(vec![Arc::clone(&sound)]);
    let mut cursor = main.subscribe_segments();
    let mut sound_cursor = sound.subscribe_segments();
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config, &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let init = segmenter.init_segment().expect("init");
    let sound_init = segmenter
        .followers
        .first_mut()
        .and_then(AudioFollower::take_init);
    let mut playlist = Playlist {
        part_target,
        ..Playlist::default()
    };
    let mut rendition = Playlist {
        part_target,
        ..Playlist::default()
    };
    let mut now = Instant::ZERO;
    for (id, arrival) in arrivals.iter().enumerate() {
        now = Instant::from_micros(arrival.at_ms as u64 * 1000);
        let track = if arrival.video { VIDEO } else { SOUND };
        writer.publish(track, RetentionClass::Timed, arrival.sample(id));
        let mut events = Vec::new();
        segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
        for event in events {
            if let SegmenterEvent::PartTarget(target) = event {
                playlist.part_target = playlist.part_target.max(target);
            }
        }
        for follower in &mut segmenter.followers {
            if let Some(target) = follower.take_part_target() {
                rendition.part_target = rendition.part_target.max(target);
            }
        }
        playlist.observe(&main, &mut cursor, &init);
        if let Some(init) = &sound_init {
            rendition.observe(&sound, &mut sound_cursor, init);
        }
    }
    segmenter.flush(now);
    playlist.observe(&main, &mut cursor, &init);
    if let Some(init) = &sound_init {
        rendition.observe(&sound, &mut sound_cursor, init);
    }
    Served {
        main: playlist,
        rendition: sound_init.map(|_| rendition),
    }
}

/// What a playlist must keep to, by name.
const ADD_UP: &str = "the parts of a segment add up to its EXTINF";
const SAME_BYTES: &str = "a segment is the bytes of its parts";
const FORWARD: &str = "decode times never go back";
const NUMBERED: &str = "a segment lists every part it ever listed, numbered from 0 without holes";
const WITHIN_TARGET: &str =
    "an EXTINF rounds to the target duration at most, but where a segment waits for its key frame";
const PART_WITHIN_TARGET: &str =
    "no part lasts longer than the part target, but one whose only picture does in the part";
/// The sound's own playlist does not state the time for which the sound is
/// lost: no part of it can (as before #5310).
const ON_TIME: &str =
    "a playlist's segments lie on the trunk's timeline from its first sample to its last";
const SAME_PARTS: &str =
    "a part of the sound's playlist states what the same part of the main one states";
const EVERY_SAMPLE: &str = "every sample of the source is served once";

/// The segments that wait for their key frame, as with a long GOP, and
/// that `EXT-X-TARGETDURATION` follows: they hold video for all of their
/// time and no key frame from the target on.
fn waiting_for_a_key_frame(playlist: &Playlist, arrivals: &[Arrival]) -> BTreeSet<u32> {
    let waits = |segment: &&Segment| {
        let video = || {
            let tracks = segment.parts.iter().flat_map(|p| &p.tracks);
            tracks.filter(|t| t.video)
        };
        let lasts: f64 = video().map(|t| t.ends - t.starts).sum();
        let from_the_target = (TARGET.as_millis() as i64 / PICTURE_MS) as usize;
        let late = video().flat_map(|t| &t.samples).skip(from_the_target);
        let key_frames = late.filter(|id| arrivals[**id as usize].sync).count();
        key_frames == 0 && lasts + 0.001 >= segment.duration.as_secs_f64()
    };
    // Parts without media stand in segments of their own, and one after those waits for its key
    // frame.
    let mut gaps = playlist.segments.iter().filter(|s| s.bytes.is_empty());
    let gap = gaps.next().map_or(u32::MAX, |s| s.number);
    let waiting = playlist
        .segments
        .iter()
        .filter(|s| s.number > gap || waits(s));
    waiting.map(|s| s.number).collect()
}

fn check(playlist: &Playlist, waiting: &BTreeSet<u32>, found: &mut Vec<(&'static str, String)>) {
    let mut last_start = [f64::MIN; 2];
    for segment in &playlist.segments {
        let n = segment.number;
        let indexes: Vec<u32> = segment.parts.iter().map(|p| p.index).collect();
        let listed = playlist
            .listed
            .range((n, 0)..=(n, u32::MAX))
            .map(|(_, i)| *i);
        let listed: Vec<u32> = listed.collect();
        if indexes != (0..indexes.len() as u32).collect::<Vec<_>>() || listed != indexes {
            found.push((
                NUMBERED,
                format!("segment {n}: {indexes:?}, listed {listed:?}"),
            ));
        }
        let rounded = (segment.duration + Duration::from_millis(500)).as_secs();
        if rounded > TARGET.as_secs() && !waiting.contains(&n) {
            found.push((
                WITHIN_TARGET,
                format!("segment {n}: {:?}", segment.duration),
            ));
        }
        if !segment.parts.is_empty() {
            let sum: Duration = segment.parts.iter().map(|p| p.duration).sum();
            if sum.abs_diff(segment.duration) > Duration::from_millis(1) {
                let stated = segment.duration;
                found.push((ADD_UP, format!("segment {n}: {stated:?}, parts {sum:?}")));
            }
            let held = segment.parts.iter().map(|p| p.bytes.len()).sum::<usize>();
            let same = held == segment.bytes.len()
                && segment
                    .parts
                    .iter()
                    .flat_map(|p| &p.bytes)
                    .eq(&segment.bytes);
            if !same {
                let (whole, parts) = (segment.bytes.len(), held);
                found.push((
                    SAME_BYTES,
                    format!("segment {n}: {whole} bytes, parts {parts}"),
                ));
            }
        }
        for part in &segment.parts {
            let index = part.index;
            let target = playlist.part_target;
            let outlasts =
                |t: &InPart| t.samples.len() == 1 && t.ends - t.starts > target.as_secs_f64();
            let one_long_picture = part.tracks.iter().any(|t| t.video && outlasts(t));
            if part.duration > target && !one_long_picture {
                let lasts = part.duration;
                found.push((PART_WITHIN_TARGET, format!("part {n}.{index}: {lasts:?}")));
            }
            for track in &part.tracks {
                let last = &mut last_start[usize::from(track.video)];
                if track.starts < *last {
                    let from = *last;
                    let to = track.starts;
                    found.push((FORWARD, format!("part {n}.{index}: {from:.3} then {to:.3}")));
                }
                *last = track.starts;
            }
        }
    }
}

fn tracks(playlist: &Playlist) -> impl Iterator<Item = &InPart> {
    let parts = playlist.segments.iter().flat_map(|s| &s.parts);
    parts.flat_map(|p| &p.tracks)
}

/// From the playlist's first sample to its last, in seconds.
fn spans(playlist: &Playlist) -> f64 {
    let starts = tracks(playlist).map(|t| t.starts).fold(f64::MAX, f64::min);
    let ends = tracks(playlist).map(|t| t.ends).fold(f64::MIN, f64::max);
    (ends - starts).max(0.0)
}

/// The playlist states a time within `media`, in seconds.
fn check_time(
    playlist: &Playlist,
    media: core::ops::RangeInclusive<f64>,
    found: &mut Vec<(&'static str, String)>,
) {
    let frame = AUDIO_FRAME as f64 / AUDIO_SCALE as f64 + 0.001;
    let ends = playlist.segments.last().map(|s| s.starts + s.duration);
    let starts = playlist.segments.first().map(|s| s.starts);
    let stated = ends
        .zip(starts)
        .map_or(0.0, |(ends, starts)| (ends - starts).as_secs_f64());
    let (least, most) = (*media.start(), *media.end());
    if stated < least - frame || stated > most + frame {
        let detail = format!("{stated:.3} s stated, {least:.3} to {most:.3} s of media");
        found.push((ON_TIME, detail));
    }
}

/// The sound's playlist states, part by part, what the main one states, but
/// for the part in which the sound ends, which the parts without media behind
/// it make up for; where one of the two lists no part (a segment without media), their
/// segments last the same. Its last segment ends with the sound it has left,
/// which states itself.
fn check_same_parts(
    main: &Playlist,
    rendition: &Playlist,
    found: &mut Vec<(&'static str, String)>,
) {
    let Some((_, before_the_last)) = rendition.segments.split_last() else {
        return;
    };
    for segment in before_the_last {
        let Some(of_main) = main.segments.iter().find(|s| s.number == segment.number) else {
            continue;
        };
        let stated = |s: &Segment| s.parts.iter().map(|p| p.duration).collect::<Vec<_>>();
        let ends = |s: &Segment| {
            let mut end = Duration::ZERO;
            let of_part = |p: &Part| {
                end += p.duration;
                end
            };
            s.parts.iter().map(of_part).collect::<Vec<_>>()
        };
        let sound_ends_in = |index: usize| {
            let media = |i: usize| segment.parts.get(i).map(|p| !p.tracks.is_empty());
            media(index) == Some(true) && media(index + 1) == Some(false)
        };
        let without_parts = segment.parts.is_empty() || of_main.parts.is_empty();
        let same = if without_parts {
            segment.duration.abs_diff(of_main.duration) < Duration::from_micros(1)
        } else {
            let own = ends(segment);
            let shared = |end: &Duration| own.iter().any(|e| e.abs_diff(*end).as_micros() < 1);
            let mut of_main = ends(of_main).into_iter().enumerate();
            (0..=1).contains(&(own.len() as i64 - of_main.len() as i64))
                && of_main.all(|(index, end)| shared(&end) || sound_ends_in(index))
        };
        if !same {
            let detail = format!(
                "segment {}: {:?} against {:?}",
                segment.number,
                stated(segment),
                stated(of_main)
            );
            found.push((SAME_PARTS, detail));
        }
    }
}

/// Every sample is served once, but for `left_out` of them, which are not.
fn check_samples(
    served: &Served,
    arrivals: usize,
    left_out: usize,
    found: &mut Vec<(&'static str, String)>,
) {
    let mut times: BTreeMap<u32, usize> = BTreeMap::new();
    for playlist in served.playlists() {
        let segments = playlist.segments.iter();
        let parts = segments.flat_map(|s| &s.parts).flat_map(|p| &p.tracks);
        for id in parts.flat_map(|t| &t.samples) {
            *times.entry(*id).or_default() += 1;
        }
    }
    let twice = times.values().filter(|times| **times > 1).count();
    let lost = arrivals - times.len();
    if twice > 0 || lost > left_out {
        found.push((
            EVERY_SAMPLE,
            format!("of {arrivals} {lost} lost and {twice} served twice"),
        ));
    }
}

/// The pictures as an MPEG-TS demultiplexer hands them on: each one when the
/// next has come, lasting until that one.
fn one_behind(source: &[Arrival]) -> Vec<Arrival> {
    behind(source, 1)
}

/// [`one_behind`] where `more` pictures must have come before one is handed
/// on, as where they are reordered.
fn behind(source: &[Arrival], more: usize) -> Vec<Arrival> {
    let mut out = source.to_vec();
    let pictures: Vec<usize> = (0..out.len()).filter(|&i| out[i].video).collect();
    let last = pictures.last().map_or(0, |&i| out[i].at_ms);
    for (n, &picture) in pictures.iter().enumerate() {
        if let Some(&next) = pictures.get(n + 1) {
            out[picture].duration = (out[next].dts - out[picture].dts) as u32;
        }
        out[picture].at_ms = pictures.get(n + more).map_or(last, |&i| source[i].at_ms);
    }
    out.sort_by_key(|a| a.at_ms);
    out
}

/// What the source does from `at_ms` on, for `length_ms`.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// The source is whole.
    None,
    VideoLost,
    /// The video is lost in a source that comes through MPEG-TS.
    VideoLostInTs,
    SoundLost,
    BothLost,
    /// Both are lost and the sound returns [`SOUND_FIRST`] before the video.
    BothLostSoundFirst,
    /// The same in a source that comes through MPEG-TS.
    BothLostSoundFirstInTs,
    PictureHeld,
    VideoLate,
    /// The video is late and the source ends before it has caught up.
    EndsWhileLate,
    /// The video is late and the source ends soon after it has come.
    EndsAfterLate,
}

impl Fault {
    /// Pictures that come when the source ends, for time the parts already
    /// stated, cannot go in a part without time: the segmenter gives that
    /// part one picture's time and reports the repair.
    fn stated_twice(self) -> Duration {
        match self {
            Fault::EndsWhileLate => Duration::from_millis(PICTURE_MS as u64),
            _ => Duration::ZERO,
        }
    }

    /// The picture that lasts through the hole comes at its end, for time
    /// that was served without pictures: a playlist of pictures alone leaves
    /// it out.
    fn left_out(self, split: bool) -> usize {
        usize::from(split && matches!(self, Fault::VideoLostInTs))
    }

    /// How much the time that a break states may differ from what one of the
    /// tracks lost: the two are lost for times that differ by less than a
    /// step of the clock, and through MPEG-TS a picture comes one behind.
    fn holes_differ(self) -> Duration {
        match self {
            Fault::BothLostSoundFirst => SOUND_FIRST,
            Fault::BothLostSoundFirstInTs => SOUND_FIRST + Duration::from_millis(PICTURE_MS as u64),
            _ => Duration::ZERO,
        }
    }
}

fn faulty(fault: Fault, gop: i64, sound_lag_ms: i64, at_ms: i64, length_ms: i64) -> Vec<Arrival> {
    let to_ms = at_ms + length_ms;
    let whole = source(LENGTH_MS, gop, sound_lag_ms);
    match fault {
        Fault::None => whole,
        Fault::VideoLost => lose(&whole, true, at_ms, to_ms),
        Fault::VideoLostInTs => one_behind(&lose(&whole, true, at_ms, to_ms)),
        Fault::SoundLost => lose(&whole, false, at_ms, to_ms),
        Fault::BothLost => lose(&lose(&whole, true, at_ms, to_ms), false, at_ms, to_ms),
        Fault::BothLostSoundFirst => {
            let sound_only = lose(&whole, true, at_ms, to_ms);
            lose(
                &sound_only,
                false,
                at_ms,
                to_ms - SOUND_FIRST.as_millis() as i64,
            )
        }
        Fault::BothLostSoundFirstInTs => one_behind(&faulty(
            Fault::BothLostSoundFirst,
            gop,
            sound_lag_ms,
            at_ms,
            length_ms,
        )),
        Fault::PictureHeld => hold_picture(&whole, at_ms, to_ms),
        Fault::VideoLate => delay_video(&whole, at_ms, to_ms),
        Fault::EndsAfterLate => {
            let short = source(to_ms + SOON_AFTER_MS, gop, sound_lag_ms);
            delay_video(&short, at_ms, to_ms)
        }
        Fault::EndsWhileLate => {
            let sound_lag_ms = sound_lag_ms.max(76);
            let short = source(to_ms, gop, sound_lag_ms);
            let after_the_last_sound = to_ms + sound_lag_ms + 24;
            delay_video(&short, at_ms, after_the_last_sound)
        }
    }
}

#[test]
fn a_playlist_states_what_it_serves_whatever_the_source_does() {
    let cases = [
        (Fault::None, 25, 0, 0),
        (Fault::None, 25, 300, 0),
        (Fault::VideoLost, 25, 0, 440),
        (Fault::VideoLost, 5, 0, 440),
        (Fault::VideoLost, 25, 0, 1480),
        (Fault::VideoLost, 25, 300, 1480),
        (Fault::VideoLost, 25, 0, 5000),
        (Fault::SoundLost, 25, 0, 1480),
        (Fault::BothLost, 25, 0, 1480),
        (Fault::PictureHeld, 5, 0, 600),
        (Fault::PictureHeld, 25, 0, 1480),
        (Fault::PictureHeld, 25, 0, 5000),
        (Fault::PictureHeld, 50, 0, 5000),
        (Fault::VideoLost, 50, 0, 5000),
        (Fault::VideoLostInTs, 25, 300, 1480),
        (Fault::VideoLostInTs, 25, 0, 5000),
        (Fault::VideoLostInTs, 25, 400, 5080),
        (Fault::VideoLostInTs, 25, 300, 6200),
        (Fault::BothLost, 50, 0, 5000),
        (Fault::BothLost, 25, 300, 2000),
        (Fault::BothLostSoundFirst, 25, 0, 5000),
        (Fault::BothLostSoundFirstInTs, 25, 0, 5000),
        (Fault::VideoLate, 25, 0, 120),
        (Fault::VideoLate, 25, 0, 960),
        (Fault::VideoLate, 25, 0, 2000),
        (Fault::VideoLate, 25, 300, 2000),
        (Fault::VideoLate, 25, 0, 2880),
        (Fault::EndsWhileLate, 25, 0, 3000),
        (Fault::EndsWhileLate, 25, 300, 2440),
        (Fault::EndsAfterLate, 25, 300, 1200),
        (Fault::EndsAfterLate, 25, 300, 2400),
    ];
    let pictures_in_a_segment = TARGET.as_millis() as i64 / PICTURE_MS;
    let mut broken: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut runs = 0;
    let pictures = pictures_in_a_segment as usize;
    for run in (0..cases.len() * 2 * pictures).step_by(sweep_stride()) {
        let case = run / (2 * pictures);
        let split = (run / pictures) % 2 == 1;
        let picture = run % pictures;
        let (fault, gop, sound_lag_ms, length_ms) = cases[case];
        runs += 1;
        let at_ms = FIRST_LOSS_MS + picture as i64 * PICTURE_MS;
        let arrivals = faulty(fault, gop, sound_lag_ms, at_ms, length_ms);
        let served = serve(split, &arrivals);
        let mut found = Vec::new();
        let waiting = waiting_for_a_key_frame(&served.main, &arrivals);
        check(&served.main, &waiting, &mut found);
        let spans_main = spans(&served.main);
        let less = fault.holes_differ().as_secs_f64();
        let more = less + fault.stated_twice().as_secs_f64();
        check_time(
            &served.main,
            spans_main - less..=spans_main + more,
            &mut found,
        );
        if let Some(rendition) = &served.rendition {
            check(rendition, &waiting, &mut found);
            let spans_rendition = spans(rendition);
            check_time(
                rendition,
                spans_rendition - less..=spans_rendition + more,
                &mut found,
            );
            check_same_parts(&served.main, rendition, &mut found);
        }
        check_samples(&served, arrivals.len(), fault.left_out(split), &mut found);
        if !split {
            let empty = served.main.segments.iter().filter(|s| s.bytes.is_empty());
            found.extend(empty.map(|segment| {
                let detail = format!("segment {}", segment.number);
                (
                    "muxed: no segment without media while the programme has tracks",
                    detail,
                )
            }));
        }
        for (property, detail) in found {
            let case = format!(
                "{fault:?} of {length_ms} ms at {at_ms} ms, key frame every {gop}, \
                 sound {sound_lag_ms} ms late, separate audio {split}: {detail}"
            );
            broken.entry(property).or_default().push(case);
        }
    }
    let report: Vec<String> = broken
        .iter()
        .map(|(property, cases)| {
            let first = cases
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n    ");
            format!("{property}: broken {} times\n    {first}", cases.len())
        })
        .collect();
    assert!(broken.is_empty(), "in {runs} runs\n{}", report.join("\n"));
}

/// The segments of a source whose track set grows by a second sound once
/// `change_at_ms` has come.
fn serve_a_track_change(arrivals: &[Arrival], change_at_ms: i64) -> Vec<SegmentEntry> {
    let (main, writer) = trunk();
    writer.set_tracks(specs());
    let mut cursor = main.subscribe_segments();
    let (segmenter, _) =
        ProgramSegmenter::try_new(&main, config(false, TARGET, PART_TARGET), Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut changed = false;
    let mut now = Instant::ZERO;
    for (id, arrival) in arrivals.iter().enumerate() {
        if arrival.at_ms >= change_at_ms && !changed {
            let mut more = specs();
            let mut second = more[1].clone();
            second.track_id = TrackId::new(3);
            more.push(second);
            writer.set_tracks(more);
            changed = true;
        }
        now = Instant::from_micros(arrival.at_ms as u64 * 1000);
        let track = if arrival.video { VIDEO } else { SOUND };
        writer.publish(track, RetentionClass::Timed, arrival.sample(id));
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &(), now);
    }
    segmenter.flush(now);
    let mut segments = Vec::new();
    while let Some(item) = cursor.poll() {
        let SegmentCursorItem::Segment(entry) = item else {
            panic!("the test's cursor fell behind");
        };
        segments.push(entry);
    }
    segments
}

/// A screen share that rests for 5 s time and again loses nothing: once the
/// first still has shown that, each is one part, and no segment is without
/// media.
#[test]
fn still_pictures_as_a_source_has_them_are_served_whole() {
    let motion = [PICTURE_MS; 25];
    let apart = [&motion[..], &[5000]].concat();
    for split in [false, true] {
        for at_its_end in [false, true] {
            let arrivals = slow_pictures(&apart, 40_000, at_its_end);
            let segments = serve(split, &arrivals).main.segments;
            let learned = Duration::from_millis(12_000);
            let later = segments.iter().filter(|s| s.starts >= learned);
            let without_media = later.clone().filter(|s| s.bytes.is_empty()).count();
            let parts = later.flat_map(|s| &s.parts);
            let longest = parts.map(|p| p.duration).max().expect("parts");
            assert_eq!(without_media, 0, "split {split}, at its end {at_its_end}");
            assert!(
                longest >= Duration::from_secs(5),
                "split {split}, at its end {at_its_end}: no part is a whole still, {longest:?}"
            );
        }
    }
}

/// The old segmenter states a long picture whole when the track set changes:
/// the new one does not state it again.
#[test]
fn a_long_picture_before_a_track_change_is_stated_once() {
    const LONG_MS: i64 = 5000;
    let short = [PICTURE_MS; 200];
    let apart = [&short[..], &[LONG_MS], &short[..]].concat();
    let length_ms: i64 = apart.iter().sum();
    let arrivals = slow_pictures(&apart, length_ms, false);
    let segments = serve_a_track_change(&arrivals, 10_000);
    let stated: Duration = segments.iter().map(|s| s.duration).sum();
    let length = Duration::from_millis(length_ms as u64);
    assert!(
        stated <= length + PART_TARGET,
        "{stated:?} stated for {length:?} of media"
    );
}

/// A change of the track set rebuilds the segmenter and starts another
/// timeline. Pictures that are late at that moment come after it: they are
/// not served twice, and the time the old timeline stated for them is not
/// stated again on the new one.
#[test]
fn late_pictures_after_a_track_change_state_no_time_twice() {
    const LENGTH_MS: i64 = 16_000;
    const LATE_FROM_MS: i64 = 8000;
    const LATE_UNTIL_MS: i64 = 10_000;
    const CHANGE_AT_MS: i64 = 9000;
    let arrivals = delay_video(&source(LENGTH_MS, 25, 0), LATE_FROM_MS, LATE_UNTIL_MS);
    let segments = serve_a_track_change(&arrivals, CHANGE_AT_MS);
    let stated: Duration = segments.iter().map(|s| s.duration).sum();
    let served: Vec<u8> = segments.iter().flat_map(|s| s.bytes.to_vec()).collect();
    let times_served = |id: usize, arrival: &Arrival| {
        let sample = arrival.data(id);
        served
            .windows(sample.len())
            .filter(|w| *w == sample)
            .count()
    };
    let pictures = arrivals.iter().enumerate().filter(|(_, a)| a.video);
    let twice: Vec<usize> = pictures
        .filter(|(id, a)| times_served(*id, a) > 1)
        .map(|(id, _)| id)
        .collect();
    assert!(twice.is_empty(), "pictures served twice: {twice:?}");
    let length = Duration::from_millis(LENGTH_MS as u64);
    let picture = Duration::from_millis(PICTURE_MS as u64);
    assert!(
        stated <= length + picture,
        "{stated:?} stated for {length:?} of media"
    );
}

/// Pictures that come `apart_ms` after one another, each lasting until the
/// next and arriving `at_its_end` (as from TS, where the next one tells how
/// long it lasts) or at its start, beside sound without a hole.
fn slow_pictures(apart_ms: &[i64], length_ms: i64, at_its_end: bool) -> Vec<Arrival> {
    let sound = source(length_ms, 1, 0).into_iter().filter(|a| !a.video);
    let mut starts_ms = 0;
    let lasting = apart_ms.iter().cycle().map_while(|lasts| {
        let picture = (starts_ms, (length_ms - starts_ms).min(*lasts));
        starts_ms += lasts;
        (picture.1 > 0).then_some(picture)
    });
    let pictures = lasting.map(|(starts_ms, lasts)| Arrival {
        at_ms: starts_ms + if at_its_end { lasts } else { 0 },
        video: true,
        dts: VIDEO_SCALE + starts_ms * VIDEO_SCALE / 1000,
        duration: (lasts * VIDEO_SCALE / 1000) as u32,
        sync: true,
    });
    let mut all: Vec<Arrival> = pictures.chain(sound).collect();
    all.sort_by_key(|a| a.at_ms);
    all
}

/// Every track's samples are served at their own times, and a playlist of
/// sound alone has each part where it puts it: counted from the first part,
/// no further than a part lasts.
fn check_places(case: &str, playlist: &Playlist, arrivals: &[Arrival], broken: &mut Vec<String>) {
    let at = |t: &InPart| {
        let first = &arrivals[*t.samples.first()? as usize];
        let scale = if t.video { VIDEO_SCALE } else { AUDIO_SCALE };
        Some((first.dts - scale) as f64 / scale as f64)
    };
    let sound_alone = tracks(playlist).all(|t| !t.video);
    let mut apart: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for segment in &playlist.segments {
        let mut place = segment.starts.as_secs_f64();
        for part in &segment.parts {
            for track in &part.tracks {
                let what = match track.video {
                    true => "pictures from their times",
                    false => "sound from its times",
                };
                if let Some(at) = at(track) {
                    apart.entry(what).or_default().push(track.starts - at);
                }
                if sound_alone {
                    let from_place = apart.entry("sound from its place").or_default();
                    from_place.push(track.starts - place);
                }
            }
            place += part.duration.as_secs_f64();
        }
    }
    for (what, apart) in apart {
        let from_first = apart.iter().map(|a| a - apart[0]);
        let furthest = from_first.fold(0.0, |f: f64, a| if a.abs() > f.abs() { a } else { f });
        if furthest.abs() > PART_TARGET.as_secs_f64() {
            broken.push(format!("{case}: {what} {furthest:.3} s"));
        }
    }
}

/// While one track has media without a hole, no time is taken out of the
/// timeline and nothing is a break, however far apart the pictures of
/// another are and however late they come: the sound's parts lie where the
/// playlist puts them.
#[test]
fn sound_without_a_hole_keeps_the_time_whatever_the_pictures_do() {
    const SCREEN: &[i64] = &[33, 15_000, 400, 5000, 33, 33, 7000, 1000, 120, 12_000, 2500];
    let mut broken = Vec::new();
    for (name, apart_ms, length_ms) in [
        ("a screen", SCREEN, 120_000),
        ("a picture every 5 s", &[5000][..], 60_000),
    ] {
        for at_its_end in [true, false] {
            for split in [false, true] {
                let arrivals = slow_pictures(apart_ms, length_ms, at_its_end);
                let served = serve(split, &arrivals);
                let case = format!("{name}, at its end {at_its_end}, separate audio {split}");
                for playlist in served.playlists() {
                    check_places(&case, playlist, &arrivals, &mut broken);
                    let breaks = playlist.segments.iter().filter(|s| s.discontinuous).count();
                    let stated: Duration = playlist.segments.iter().map(|s| s.duration).sum();
                    let stated = stated.as_secs_f64();
                    let media = length_ms as f64 / 1000.0;
                    if breaks > 0 {
                        broken.push(format!("{case}: {breaks} breaks"));
                    }
                    let frame = AUDIO_FRAME as f64 / AUDIO_SCALE as f64;
                    if (stated - media).abs() > PART_TARGET.as_secs_f64() + frame {
                        broken.push(format!("{case}: {stated:.3} s stated for {media:.3} s"));
                    }
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The sound of `source` arrives `lag_ms` after its time.
fn late_sound(source: &[Arrival], lag_ms: i64) -> Vec<Arrival> {
    let mut out = source.to_vec();
    for a in out.iter_mut().filter(|a| !a.video) {
        a.at_ms += lag_ms;
    }
    out.sort_by_key(|a| a.at_ms);
    out
}

/// Time is taken out of the timeline where no track has media, and only
/// there: what one track has while another is silent is led by it, and the
/// break is where the last track ended, however late the sound comes and
/// whichever way the pictures say how long they last.
#[test]
fn time_is_taken_out_only_where_no_track_has_media() {
    const LENGTH_MS: i64 = 24_000;
    let holes = [
        ("both lose 5 s", 8000, Some(8000), 13_000),
        ("the pictures alone lose 15 s", 5000, None, 20_000),
    ];
    let mut broken = Vec::new();
    for (name, pictures_from, sound_from, back) in holes {
        for (in_ts, lag_ms, split) in [
            (false, 0, false),
            (false, 0, true),
            (true, 0, false),
            (true, 0, true),
            (false, 300, false),
            (true, 300, true),
            (false, 2000, true),
            (true, 2000, false),
        ] {
            let whole = source(LENGTH_MS, 25, 0);
            let mut arrivals = lose(&whole, true, pictures_from, back);
            if let Some(from) = sound_from {
                arrivals = lose(&arrivals, false, from, back);
            }
            arrivals = late_sound(&arrivals, lag_ms);
            if in_ts {
                arrivals = one_behind(&arrivals);
            }
            let served = serve(split, &arrivals);
            let case = format!("{name}, in TS {in_ts}, sound {lag_ms} ms late, split {split}");
            let silent_from = sound_from.map(|from| from.max(pictures_from));
            let out = silent_from.map_or(0.0, |from| (back - from) as f64 / 1000.0);
            let part = PART_TARGET.as_secs_f64();
            for playlist in served.playlists() {
                let Some(first) = playlist.segments.first() else {
                    broken.push(format!("{case}: nothing served"));
                    continue;
                };
                check_places(&case, playlist, &arrivals, &mut broken);
                let breaks: Vec<&Segment> = playlist
                    .segments
                    .iter()
                    .filter(|s| s.discontinuous)
                    .collect();
                if breaks.len() != usize::from(silent_from.is_some()) {
                    broken.push(format!("{case}: {} breaks", breaks.len()));
                }
                let stated: Duration = playlist.segments.iter().map(|s| s.duration).sum();
                let media = LENGTH_MS as f64 / 1000.0 - out;
                if (stated.as_secs_f64() - media).abs() > part {
                    broken.push(format!("{case}: {stated:.3?} stated for {media:.3} s"));
                }
                for after in breaks {
                    let last = playlist.segments.iter().rfind(|s| s.number < after.number);
                    for video in [true, false] {
                        let in_last = last.iter().flat_map(|s| &s.parts).flat_map(|p| &p.tracks);
                        let of_track: Vec<&InPart> = in_last.filter(|t| t.video == video).collect();
                        let [first, .., end] = &of_track[..] else {
                            continue;
                        };
                        let media = end.ends - first.starts;
                        let count: usize = of_track.iter().map(|t| t.samples.len()).sum();
                        let frame = match video {
                            true => PICTURE_MS as f64 / 1000.0,
                            false => AUDIO_FRAME as f64 / AUDIO_SCALE as f64,
                        };
                        if (media - count as f64 * frame).abs() > frame / 2.0 {
                            broken.push(format!(
                                "{case}: {count} samples before the break last {media:.3} s, video {video}"
                            ));
                        }
                    }
                    // In one playlist with pictures that come one behind, the sound that
                    // returns before the first of them may still be before the break (#5267).
                    let either = if in_ts && !split { PICTURE_MS } else { 0 };
                    for segment in &playlist.segments {
                        let at_ms = |(video, sample): &(bool, u32)| {
                            let scale = if *video { VIDEO_SCALE } else { AUDIO_SCALE };
                            (arrivals[*sample as usize].dts - scale) * 1000 / scale
                        };
                        let tracks = segment.parts.iter().flat_map(|p| &p.tracks);
                        let samples = tracks.flat_map(|t| t.samples.iter().map(|s| (t.video, *s)));
                        let samples =
                            samples.filter(|s| s.0 || !(back..back + either).contains(&at_ms(s)));
                        let behind = |s: &(bool, u32)| at_ms(s) >= back;
                        let misplaced = samples
                            .filter(|s| behind(s) != (segment.number >= after.number))
                            .count();
                        if misplaced > 0 {
                            broken.push(format!(
                                "{case}: {misplaced} samples of segment {} on the other side of the break",
                                segment.number
                            ));
                        }
                    }
                    let before = playlist.segments.iter().filter(|s| s.number < after.number);
                    let before: Duration = before.map(|s| s.duration).sum();
                    let ended = silent_from.unwrap_or(0) as f64 / 1000.0;
                    if (before.as_secs_f64() - ended).abs() > part {
                        broken.push(format!(
                            "{case}: break after {before:.3?}, not {ended:.3} s"
                        ));
                    }
                    let later = (after.starts - first.starts).as_secs_f64();
                    if (later - back as f64 / 1000.0).abs() > part {
                        broken.push(format!("{case}: goes on at {later:.3} s"));
                    }
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// A break states as a hole the time in which nothing arrived, and no more:
/// a jump of the source's clock without an outage states none, also when the
/// source has fallen behind real time since it connected.
///
/// A source that came in a burst and is ahead of real time states an outage
/// shorter by what it was ahead: after it the date agrees with arrival again,
/// which is what the first segment's date is reckoned from.
#[test]
fn a_break_states_the_time_in_which_nothing_arrived() {
    const JUMP_MS: i64 = 30_000;
    const BREAKS_MS: i64 = 8000;
    const STALLS_MS: i64 = 4000;
    // (the case, how far ahead (+) or behind (-) of real time the source is from `STALLS_MS`
    // on, the outage, a jump after it)
    let cases = [
        ("a jump", 0, 0, true),
        ("a jump of a source that is ahead", 4000, 0, true),
        ("a jump of a source that fell behind", -3000, 0, true),
        ("an outage of a source that fell behind", -3000, 5000, false),
        ("a jump during an outage", 0, 5000, true),
    ];
    let mut broken = Vec::new();
    for (name, ahead_ms, outage_ms, jumps) in cases {
        for split in [false, true] {
            let back_ms = BREAKS_MS + outage_ms;
            let whole = source(LENGTH_MS, 25, 0);
            let mut arrivals = lose(&whole, true, BREAKS_MS, back_ms);
            arrivals = lose(&arrivals, false, BREAKS_MS, back_ms);
            for a in &mut arrivals {
                if jumps && a.at_ms >= back_ms {
                    let scale = if a.video { VIDEO_SCALE } else { AUDIO_SCALE };
                    a.dts += JUMP_MS * scale / 1000;
                }
                if a.at_ms >= STALLS_MS {
                    a.at_ms = (a.at_ms - ahead_ms).max(STALLS_MS);
                }
            }
            arrivals.sort_by_key(|a| a.at_ms);
            let served = serve(split, &arrivals);
            let case = format!("{name}, split {split}");
            for playlist in served.playlists() {
                let after: Vec<usize> = (0..playlist.segments.len())
                    .filter(|&i| playlist.segments[i].discontinuous)
                    .collect();
                let [after] = after[..] else {
                    broken.push(format!("{case}: {} breaks", after.len()));
                    continue;
                };
                let before = &playlist.segments[after - 1];
                let hole = playlist.segments[after].starts - (before.starts + before.duration);
                if hole.abs_diff(Duration::from_millis(outage_ms as u64)) > PART_TARGET {
                    broken.push(format!("{case}: a hole of {hole:.3?}, not {outage_ms} ms"));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// The parts of `playlist` that state another time than their pictures
/// take, and what breaks the rule of [`a_part_states_the_time_its_pictures_take`].
fn untrue_parts(case: &str, playlist: &Playlist, arrivals: &[Arrival]) -> (usize, Vec<String>) {
    const MS: f64 = 0.001;
    fn pictures(part: &Part) -> Option<&InPart> {
        part.tracks.iter().find(|t| t.video)
    }
    let target = playlist.part_target.as_secs_f64();
    let within = |lasts: f64| (0.85 * target - MS..=target + MS).contains(&lasts);
    let lasts = |sample: &u32| arrivals[*sample as usize].duration as f64 / VIDEO_SCALE as f64;
    let (mut untrue, mut broken) = (0, Vec::new());
    for segment in &playlist.segments {
        let parts = segment.parts.iter().filter_map(pictures);
        let in_segment: Vec<u32> = parts.flat_map(|t| t.samples.iter().copied()).collect();
        let mut place = segment.starts.as_secs_f64();
        let mut taken = 0;
        let mut after_untrue = false;
        for (index, part) in segment.parts.iter().enumerate() {
            let stated = part.duration.as_secs_f64();
            let ends = place + stated;
            let Some(held) = pictures(part) else {
                place = ends;
                continue;
            };
            let rest = &in_segment[taken..];
            taken += held.samples.len();
            let mut sum = 0.0;
            let a_cut_fits = rest.iter().any(|sample| {
                sum += lasts(sample);
                within(sum)
            });
            let fits = a_cut_fits || sum <= target + MS;
            let last = index + 1 == segment.parts.len();
            let true_start = (held.starts - place).abs() <= MS;
            let true_end = (held.ends - ends).abs() <= MS;
            if !true_start && !after_untrue {
                let late = held.starts - place;
                broken.push(format!(
                    "{case}: pictures begin {late:.3} s after their part"
                ));
            }
            if true_start && fits && !true_end {
                let holds = held.ends - held.starts;
                broken.push(format!(
                    "{case}: a part of {stated:.3} s holds {holds:.3} s of pictures"
                ));
            }
            if !last && !within(stated) {
                broken.push(format!("{case}: a part of {stated:.3} s"));
            }
            after_untrue = !true_end;
            untrue += usize::from(!true_end);
            place = ends;
        }
    }
    (untrue, broken)
}

/// A part states the time its pictures take: they begin where the playlist
/// puts the part and end where it ends, and a part that another follows
/// lasts 85% to 100% of the part target (RFC 8216bis section 4.4.4.9), also
/// where the source lost a picture or two and its demultiplexer states the
/// picture before them as lasting through. A client that places each part by
/// the playlist (Shaka sets its offset from the part's start and its first
/// decode time) drops pictures when the two are a fraction of a frame apart;
/// AVPlayer stops for good on a part outside those limits.
///
/// Only where no picture ends within those limits does a part state a time
/// within them and hold another, and the part after it begins before its
/// pictures: a client that stops for good on a part outside the limits is
/// worse than one that stumbles once. At a part target of 0.5 s that is one
/// position in a part of two lost pictures at 24 and 25 pictures a second
/// and none of one lost picture (at 29.97 the part is half a millisecond
/// over, less than a client tells apart); at 1 s there is none; at 0.25 s it
/// is one position of one lost picture at 24 to 30 pictures a second.
#[test]
fn a_part_states_the_time_its_pictures_take() {
    const SEGMENTS: i64 = 3;
    // (the segment target in s, the part target in ms, ticks of a picture, pictures lost,
    // positions with an untrue part)
    let table = [
        (4, 500, 3750, 1, 0),
        (4, 500, 3600, 1, 0),
        (4, 500, 3003, 1, 0),
        (4, 500, 3000, 1, 0),
        (4, 500, 1800, 1, 0),
        (4, 500, 1500, 1, 0),
        (4, 500, 3750, 2, 1),
        (4, 500, 3600, 2, 1),
        (4, 500, 3003, 2, 0),
        (4, 500, 3000, 2, 0),
        (4, 500, 1800, 2, 0),
        (4, 500, 1500, 2, 0),
        (4, 1000, 3750, 2, 0),
        (4, 1000, 3600, 2, 0),
        (4, 1000, 3003, 2, 0),
        (4, 1000, 3000, 2, 0),
        (4, 1000, 1800, 2, 0),
        (4, 1000, 1500, 2, 0),
        (1, 250, 3750, 1, 1),
        (1, 250, 3600, 1, 1),
        (1, 250, 3000, 1, 1),
        (1, 250, 1800, 1, 0),
        (1, 250, 1500, 1, 0),
        (1, 500, 3600, 1, 0),
        (2, 500, 3600, 2, 1),
    ];
    let mut broken = std::collections::BTreeSet::new();
    for (case, (segment_s, part_ms, picture, lost, positions)) in table.iter().enumerate() {
        if case % sweep_stride() != 0 {
            continue;
        }
        let (segment_s, part_ms, picture, lost, positions) =
            (*segment_s, *part_ms, *picture, *lost, *positions);
        let part_target = Duration::from_millis(part_ms);
        let gop = segment_s * VIDEO_SCALE / picture;
        let whole = source_of(picture, SEGMENTS * segment_s * 1000, gop, 0);
        let in_a_part = part_ms as i64 * VIDEO_SCALE / 1000 / picture;
        let case = format!(
            "segments of {segment_s} s, part target {part_ms} ms, pictures of {picture} ticks, {lost} lost"
        );
        let mut untrue_at = 0;
        let of_a_part = in_a_part..2 * in_a_part;
        let before_the_next_segment = gop - in_a_part - lost as i64..gop - lost as i64 + 1;
        for position in of_a_part.clone().chain(before_the_next_segment) {
            let first = (gop + position) as usize;
            let lost_pictures = whole.iter().filter(|a| a.video).skip(first).take(lost);
            let lost_at: Vec<i64> = lost_pictures.map(|a| a.dts).collect();
            let kept = whole
                .iter()
                .filter(|a| !(a.video && lost_at.contains(&a.dts)));
            let arrivals = one_behind(&kept.cloned().collect::<Vec<_>>());
            let target = Duration::from_secs(segment_s as u64);
            let served = serve_as(config(false, target, part_target), &arrivals);
            let (untrue, found) = untrue_parts(&case, &served.main, &arrivals);
            untrue_at += usize::from(untrue > 0 && of_a_part.contains(&position));
            broken.extend(found);
        }
        if untrue_at != positions {
            broken.insert(format!("{case}: an untrue part at {untrue_at} positions"));
        }
    }
    let broken: Vec<String> = broken.into_iter().collect();
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// A loss of the pictures beside sound that goes on, through MPEG-TS, where
/// the last pictures before it come only with the first one after it.
///
/// Where the pictures have a playlist of their own, every part and segment
/// holds media of the time that the playlist gives it, and the time without
/// pictures is one run of segments without media: pictures that come for a
/// time already served are left out, and no others. In one playlist with the
/// sound they are served, and the last one lasts through the hole: a player
/// has one source buffer for both, whose buffered range ends where one of
/// them has nothing (hls.js stood for the hole and as long again).
#[test]
fn a_hole_in_the_pictures_is_one_and_holds_no_media_of_another_time() {
    let mut broken = Vec::new();
    for lost_ms in [1000, 3000, 5000] {
        for (more, sound_lag_ms) in [(1, 0), (2, 0), (3, 300)] {
            for (from_ms, split) in (0..25).flat_map(|n| [(n, false), (n, true)]) {
                let at = from_ms as usize * 2 + usize::from(split);
                let stride = if test_fixtures::process::browser::long_runs_enabled() {
                    1
                } else {
                    POSITION_STRIDE
                };
                if !at.is_multiple_of(stride) {
                    continue;
                }
                let from_ms = FIRST_LOSS_MS + from_ms * PICTURE_MS;
                let back_ms = from_ms + lost_ms;
                let whole = source(LENGTH_MS, 25, sound_lag_ms);
                let arrivals = behind(&lose(&whole, true, from_ms, back_ms), more);
                let served = serve(split, &arrivals);
                let case = format!(
                    "{lost_ms} ms lost at {from_ms} ms, {more} behind, sound {sound_lag_ms} ms late, split {split}"
                );
                if !split {
                    let pictures: Vec<&InPart> = tracks(&served.main).filter(|t| t.video).collect();
                    for pair in pictures.windows(2) {
                        let hole = pair[1].starts - pair[0].ends;
                        if hole > 0.001 {
                            let from = pair[0].ends;
                            broken.push(format!(
                                "{case}: no picture for {hole:.3} s from {from:.3} s"
                            ));
                        }
                    }
                }
                let of_their_own = served.rendition.as_ref().map(|sound| [&served.main, sound]);
                for playlist in of_their_own.into_iter().flatten() {
                    let leads = tracks(playlist).any(|t| t.video);
                    let mut pictures = Vec::new();
                    for segment in &playlist.segments {
                        if segment.bytes.is_empty() {
                            pictures.push(false);
                        }
                        let mut in_segment = segment.starts.as_secs_f64();
                        for part in &segment.parts {
                            pictures.push(part.tracks.iter().any(|t| t.video));
                            for track in part.tracks.iter().filter(|t| t.video == leads) {
                                let early = in_segment - track.starts;
                                if early > PICTURE_MS as f64 / 1000.0 + 0.001 {
                                    broken.push(format!(
                                        "{case}: segment {} at {in_segment:.3} s holds media of {:.3} s",
                                        segment.number, track.starts
                                    ));
                                }
                            }
                            in_segment += part.duration.as_secs_f64();
                        }
                    }
                    let holes = pictures.windows(2).filter(|p| p[0] && !p[1]).count();
                    if leads && holes != 1 {
                        broken.push(format!("{case}: {holes} runs without pictures"));
                    }
                }
                let served: BTreeSet<u32> = served
                    .playlists()
                    .flat_map(tracks)
                    .flat_map(|t| t.samples.iter().copied())
                    .collect();
                for (id, arrival) in arrivals.iter().enumerate() {
                    let at_ms = (arrival.dts - VIDEO_SCALE) * 1000 / VIDEO_SCALE;
                    let held_back = split
                        && arrival.video
                        && (from_ms - more as i64 * PICTURE_MS..from_ms).contains(&at_ms);
                    if !served.contains(&(id as u32)) && !held_back {
                        broken.push(format!("{case}: the sample at {at_ms} ms is not served"));
                    }
                }
            }
        }
    }
    let count = broken.len();
    broken.truncate(12);
    assert!(broken.is_empty(), "{count}\n{}", broken.join("\n"));
}

/// The part in which the sound ends lasts as long as its sound, and the
/// time behind it is stated without media: a client waits for the sound that
/// a part states (hls.js asked for the part again and again).
#[test]
fn the_part_in_which_the_sound_ends_states_no_more() {
    let frame = AUDIO_FRAME as f64 / AUDIO_SCALE as f64;
    let mut broken = Vec::new();
    for length_ms in [1480, 5000] {
        for picture in 0..25 {
            let at_ms = FIRST_LOSS_MS + picture * PICTURE_MS;
            let served = serve(true, &faulty(Fault::SoundLost, 25, 0, at_ms, length_ms));
            let rendition = served.rendition.expect("the sound's playlist");
            let parts = rendition.segments.iter().flat_map(|s| &s.parts);
            for part in parts {
                let Some(sound) = part.tracks.first() else {
                    continue;
                };
                let (stated, holds) = (part.duration.as_secs_f64(), sound.ends - sound.starts);
                let ends_ms = (sound.ends * 1000.0) as i64;
                if (at_ms - 1..at_ms + 23).contains(&ends_ms) && stated - holds > frame + 0.001 {
                    broken.push(format!(
                        "{length_ms} ms lost at {at_ms} ms: {stated:.3} s stated, {holds:.3} s held"
                    ));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// After a loss of both tracks sound and picture stand as far apart as in
/// the source, within one sound frame and, where the two are lost for times
/// that differ by less than a step of the clock, that difference; through
/// MPEG-TS a picture more, which comes one behind. Whichever track ends or
/// returns first and however late the sound comes.
#[test]
fn sound_and_picture_stand_as_far_apart_after_a_break_as_in_the_source() {
    const LENGTH_MS: i64 = 24_000;
    const LOST_MS: i64 = 5000;
    const STEP_OF_THE_CLOCK_MS: i64 = 100;
    let frame = AUDIO_FRAME as f64 / AUDIO_SCALE as f64;
    let mut cases = Vec::new();
    for sound_ends in [-500, -100, 0, 400] {
        for sound_returns in [-200, -20, 0, 100] {
            for sound_late in [0, 700] {
                cases.push((sound_ends, sound_returns, sound_late));
            }
        }
    }
    let mut broken = Vec::new();
    for (sound_ends, sound_returns, sound_late) in cases {
        for from_ms in [8000, 8440] {
            for in_ts in [false, true] {
                let to_ms = from_ms + LOST_MS;
                let whole = source(LENGTH_MS, 25, 0);
                let pictures = lose(&whole, true, from_ms, to_ms);
                let both = lose(
                    &pictures,
                    false,
                    from_ms + sound_ends,
                    to_ms + sound_returns,
                );
                let mut arrivals = late_sound(&both, sound_late);
                if in_ts {
                    arrivals = one_behind(&arrivals);
                }
                let served = serve(true, &arrivals);
                let moved = |playlist: &Playlist| {
                    let last = tracks(playlist).last().expect("media");
                    let first = &arrivals[last.samples[0] as usize];
                    let scale = if last.video { VIDEO_SCALE } else { AUDIO_SCALE };
                    last.starts - first.dts as f64 / scale as f64
                };
                let sound = served.rendition.as_ref().expect("the sound's playlist");
                let apart = moved(sound) - moved(&served.main);
                let holes_differ = (sound_returns - sound_ends).abs();
                let stays = if holes_differ <= STEP_OF_THE_CLOCK_MS {
                    holes_differ as f64 / 1000.0
                } else {
                    0.0
                };
                let comes_behind = if in_ts {
                    PICTURE_MS as f64 / 1000.0
                } else {
                    0.0
                };
                if apart.abs() > frame + stays + comes_behind + 0.001 {
                    broken.push(format!(
                        "lost from {from_ms} ms, in TS {in_ts}, sound ends {sound_ends} ms, returns \
                         {sound_returns} ms and comes {sound_late} ms later: {apart:.3} s apart"
                    ));
                }
                let breaks = |playlist: &Playlist| {
                    let segments = playlist.segments.iter();
                    let broken = segments.filter(|s| s.discontinuous);
                    broken.map(|s| s.number).collect::<Vec<_>>()
                };
                if breaks(sound) != breaks(&served.main) {
                    broken.push(format!("lost from {from_ms} ms: breaks differ"));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}
