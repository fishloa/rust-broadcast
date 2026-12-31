//! Teletext subtitles beside pictures and sound of which some is lost, or
//! whose clock jumps: every cue lies where the pictures of its time lie,
//! however the source is delivered and however late its subtitles are.
#![cfg(feature = "test-support")]

mod rig;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use media_plane::ingress::ProgramId;
use media_plane::publish_queue::PublishQueueLimits;
use media_plane::segmenter::audio::AudioFollower;
use media_plane::segmenter::program::{ProgramSegmenter, SiblingTrunks};
use media_plane::segmenter::subtitle::{SubtitleFollower, TeletextPage};
use media_plane::trunk::{RetentionClass, SegmentCursorItem, Trunk};
use test_harness::collect::{CollectMode, CollectedTrack, media_from_mp4, media_from_ts};
use transmux::pipeline::CodecConfig;
use transmux::{Sample, TrackSpec};

use rig::{AudioTrunks, config, trunk};

const LENGTH_MS: i64 = 60_000;
const START_MS: i64 = 20_000;
const FRAME_MS: i64 = 40;
/// Pictures, sound and subtitles.
const TRACKS: usize = 3;
const APART_S: f64 = 0.05;

struct Subtitles {
    trunk: Arc<Trunk>,
    of: TrackSpec,
}

impl SiblingTrunks for Subtitles {
    fn build_audio_followers(
        &self,
        main: &Trunk,
        mapped: &[(usize, TrackSpec)],
        target: Duration,
        part: Duration,
        now: Instant,
    ) -> Vec<AudioFollower> {
        AudioTrunks(Vec::new()).build_audio_followers(main, mapped, target, part, now)
    }

    fn build_subtitle_followers(
        &self,
        _: &Trunk,
        _: &[TrackSpec],
        now: Instant,
    ) -> Vec<SubtitleFollower> {
        let page = TeletextPage {
            source_track: self.of.track_id,
            language: "fre".into(),
            hearing_impaired: false,
            magazine: 8,
            page: 0x89,
        };
        let limits = PublishQueueLimits::for_profile(Profile::Server);
        let follower =
            SubtitleFollower::try_new(&page, self.of.timescale, &self.trunk, limits, now);
        follower.into_iter().collect()
    }
}

#[derive(Clone, Copy, Debug)]
struct Delivery {
    subtitles_late_ms: i64,
    with_the_next: bool,
    batch_ms: i64,
}

/// What happens to the source, in milliseconds: when nothing of it comes, and from when on its
/// clock is off by how much.
struct Happens<'a> {
    lost: &'a [(i64, i64)],
    jump: (i64, i64),
}

/// Where the cues and the pictures are served, by their times in the source.
struct Served {
    cues: BTreeMap<String, f64>,
    pictures: Vec<(i64, f64)>,
}

fn serve(teletext: &CollectedTrack, happens: &Happens, delivery: Delivery) -> Served {
    let capture = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let spec = |video: bool, id: u32| {
        let mut of_kind = capture.tracks.iter().map(|t| &t.spec);
        let of_kind = of_kind.find(|spec| spec.config.is_video() == video);
        let mut spec = of_kind.expect("a track of each kind").clone();
        spec.track_id = TrackId::new(id);
        spec
    };
    let mut of_text = teletext.spec.clone();
    of_text.track_id = TrackId::new(TRACKS as u32);
    let specs = [spec(true, 1), spec(false, 2), of_text];
    let there = |at: &i64| {
        !happens
            .lost
            .iter()
            .any(|(from, to)| (*from..*to).contains(at))
    };
    let ticks = |track: usize, ms: i64| ms * i64::from(specs[track].timescale.get()) / 1000;
    let clock = |at: i64| {
        START_MS
            + at
            + if at >= happens.jump.0 {
                happens.jump.1
            } else {
                0
            }
    };
    let arrives = |at: i64| match delivery.batch_ms {
        0 => at,
        batch => (at / batch + 1) * batch,
    };
    let mut feed: Vec<(i64, usize, Sample)> = Vec::new();
    let times: Vec<i64> = (0..LENGTH_MS / FRAME_MS)
        .map(|n| n * FRAME_MS)
        .filter(there)
        .collect();
    let mut pictures = Vec::new();
    for (n, at) in times.iter().copied().enumerate() {
        let next = times.get(n + 1).copied().unwrap_or(at + FRAME_MS);
        let until_next = clock(next) - clock(at);
        let (lasts, comes) = match delivery.with_the_next {
            true if until_next > 0 => (until_next, next),
            true => (FRAME_MS, next),
            false => (FRAME_MS, at),
        };
        let sync = pictures.len() % 50 == 0;
        for track in 0..2 {
            let lasts = u32::try_from(ticks(track, if track == 0 { lasts } else { FRAME_MS }));
            let dts = Some(ticks(track, clock(at)));
            let data = vec![0, 0, 0, 1, if sync { 0x65 } else { 0x41 }];
            let sample = Sample::new(data, dts, dts, lasts.ok(), sync || track == 1);
            let comes = if track == 0 { comes } else { at };
            feed.push((arrives(comes), track, sample.expect("a sample")));
        }
        pictures.push(at);
    }
    let pts = |s: &Sample| s.timing.and_then(|t| t.pts());
    let first = teletext
        .samples
        .iter()
        .filter_map(pts)
        .min()
        .expect("a time");
    for sample in &teletext.samples {
        let Some(at) = pts(sample).map(|pts| (pts - first) / 90).filter(there) else {
            continue;
        };
        let dts = Some(ticks(2, clock(at)));
        let sample = Sample::new(sample.data.to_vec(), dts, dts, None, false);
        let comes = arrives(at + delivery.subtitles_late_ms);
        feed.push((comes, 2, sample.expect("a sample")));
    }
    feed.sort_by_key(|(comes, ..)| *comes);

    let (main, writer) = trunk();
    let (text, _text_writer) = trunk();
    writer.set_tracks(specs.to_vec());
    let siblings = Subtitles {
        trunk: Arc::clone(&text),
        of: specs[2].clone(),
    };
    let config = config(false, Duration::from_secs(4), Duration::from_millis(500));
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config, &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let init = segmenter.init_segment().expect("init").to_vec();
    let (mut of_main, mut of_text) = (main.subscribe_segments(), text.subscribe_segments());
    let mut now = Instant::ZERO;
    for (comes, track, sample) in feed {
        now = Instant::from_millis(comes as u64);
        writer.publish(specs[track].track_id, RetentionClass::Timed, sample);
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
    }
    segmenter.flush(now);

    let mut places = Vec::new();
    while let Some(SegmentCursorItem::Segment(entry)) = of_main.poll() {
        let whole = [&init[..], &entry.bytes].concat();
        let media = media_from_mp4(&whole, CollectMode::Seekable).expect("served fMP4");
        for track in media.tracks.iter().filter(|t| t.spec.config.is_video()) {
            let scale = f64::from(track.spec.timescale.get());
            let dts = track.samples.iter().filter_map(|s| s.timing?.dts());
            places.extend(dts.map(|dts| dts as f64 / scale));
        }
    }
    let mut cues = BTreeMap::new();
    while let Some(SegmentCursorItem::Segment(entry)) = of_text.poll() {
        let text = String::from_utf8(entry.bytes.to_vec()).expect("text");
        assert!(text.contains("LOCAL:00:00:00.000,MPEGTS:0"), "{text}");
        for cue in text.split("\n\n").filter(|cue| cue.contains(" --> ")) {
            let (times, words) = cue.split_once('\n').expect("a cue has words");
            let starts = times.split(" --> ").next().expect("a start");
            let starts = starts.split(':').fold(0.0, |all, part| {
                all * 60.0 + part.parse::<f64>().expect("a number")
            });
            cues.entry(words.to_string()).or_insert(starts);
        }
    }
    assert_eq!(places.len(), pictures.len(), "{delivery:?}");
    Served {
        cues,
        pictures: pictures.into_iter().zip(places).collect(),
    }
}

#[test]
fn a_cue_lies_where_the_pictures_of_its_time_lie() {
    let Some(path) = test_fixtures::tsduck("input/test-012.ts", "media-plane") else {
        return;
    };
    let capture = media_from_ts(&std::fs::read(path).expect("the capture")).expect("demux");
    let mut tracks = capture.tracks.iter();
    let teletext = tracks.find(|t| matches!(t.spec.config, CodecConfig::Data { .. }));
    let teletext = teletext.expect("the capture has teletext");
    let whole = |lost| Happens { lost, jump: (0, 0) };
    let at_once = Delivery {
        subtitles_late_ms: 0,
        with_the_next: false,
        batch_ms: 0,
    };
    let clean = serve(teletext, &whole(&[]), at_once).cues;
    assert!(clean.len() >= 8, "{clean:?}");
    let jump = |jump| Happens { lost: &[], jump };
    let all = [
        ("one outage", whole(&[(11_960, 15_800)])),
        ("an early outage", whole(&[(1720, 8000)])),
        ("two outages", whole(&[(8960, 10_200), (13_000, 18_800)])),
        ("a jump on", jump((13_000, 100_000))),
        ("a jump back", jump((13_000, -15_000))),
    ];
    let mut broken = Vec::new();
    for (name, happens) in &all {
        for subtitles_late_ms in [100, 1500] {
            for (with_the_next, batch_ms) in [(false, 0), (true, 0), (false, 1000)] {
                let delivery = Delivery {
                    subtitles_late_ms,
                    with_the_next,
                    batch_ms,
                };
                let served = serve(teletext, happens, delivery);
                let mut compared = 0;
                for (words, at_s) in &served.cues {
                    // One that began in an outage, or was cut short by it, has no picture there.
                    let Some(own_s) = clean.get(words) else {
                        continue;
                    };
                    let own_ms = (own_s * 1000.0) as i64;
                    let near = |(from, to): &(i64, i64)| (*from..to + 500).contains(&own_ms);
                    if happens.lost.iter().any(near) {
                        continue;
                    }
                    compared += 1;
                    let mut before = served.pictures.iter().rev();
                    let (at, place_s) = before.find(|(at, _)| *at <= own_ms).expect("a picture");
                    let off = at_s - own_s - (place_s - *at as f64 / 1000.0);
                    if off.abs() > APART_S {
                        let words = words.replace('\n', " ");
                        broken.push(format!("{words:?} {off:.2} s off: {name}, {delivery:?}"));
                    }
                }
                assert!(compared >= 4, "{compared} cues: {name}, {delivery:?}");
            }
        }
    }
    let count = broken.len();
    let first: Vec<&String> = broken.iter().step_by(count / 20 + 1).collect();
    assert!(broken.is_empty(), "{count} cues\n{first:#?}");
}
