//! The Interface-1 producer over ffmpeg's tracks (#4882): what it pushes
//! is decoded by FFmpeg, and its timeline, numbers and brands are read
//! back from the pushed bytes.

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_core::stage::Instant;
use broadcast_dash::Mpd;
use bytes::Bytes;
use dash_runtime::ingest::cmaf_sender::{CmafNaming, CmafSenderConfig};
use dash_runtime::ingest::cmaf_source::{CmafSource, CmafSourceEvent};
use dash_runtime::ingest::interface2::sender::{ResponseHead, SenderLimits, SenderTimings};
use http::StatusCode;
use test_harness::collect::{CollectMode, CollectedTrack, media_from_mp4};
use transmux::Sample;

use crate::common::{ffmpeg_decode, mfhd_sequence, styp_lists, tfdt};

const TARGET: Duration = Duration::from_secs(2);
/// The wall-clock second the session starts at.
const WALL: i64 = 1_765_000_000;
/// Fills any loss these tests make.
const FILL: Duration = Duration::from_secs(30);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

/// Stream `stream` of ffmpeg's capture: 8 s; the video is 25 fps with a
/// sync sample every 2 s (samples 0, 50, 100, 150).
fn track(stream: u32, who: &str) -> Option<CollectedTrack> {
    let dir = "dash/ingest-interface2/cap-dash";
    let log = test_fixtures::require(&format!("{dir}/requests.jsonl"), who)?;
    let base = log.parent().unwrap().to_path_buf();
    let mut image =
        std::fs::read(base.join(format!("body-live__init-stream{stream}.m4s"))).unwrap();
    for n in 1..=4 {
        image.extend(
            std::fs::read(base.join(format!("body-live__chunk-stream{stream}-{n:05}.m4s")))
                .unwrap(),
        );
    }
    let mut collected = media_from_mp4(&image, CollectMode::Seekable).unwrap();
    Some(collected.tracks.remove(0))
}

fn source_with(specs: &[transmux::TrackSpec], naming: CmafNaming, fill: Duration) -> CmafSource {
    let config = CmafSenderConfig::new(
        url::Url::parse("http://h/pp/").unwrap(),
        naming,
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .unwrap();
    CmafSource::new(
        config,
        specs,
        TARGET,
        fill,
        isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        jiff::Timestamp::from_second(WALL).unwrap(),
        at(0),
    )
}

fn source(specs: &[transmux::TrackSpec]) -> CmafSource {
    source_with(specs, CmafNaming::Manifest, FILL)
}

/// What the source pushed for one track.
#[derive(Default)]
struct Pushed {
    header: Bytes,
    /// `(number, body)` in upload order.
    segments: Vec<(u64, Bytes)>,
}

impl Pushed {
    fn bodies(&self) -> Vec<&[u8]> {
        self.segments.iter().map(|(_, b)| b.as_ref()).collect()
    }
}

/// Answer every due request 200; `(path, body)` in order and the last MPD.
fn drain(s: &mut CmafSource, now: Instant) -> (Vec<(String, Bytes)>, Option<Bytes>) {
    let mut sent = Vec::new();
    let mut mpd = None;
    while let Some(request) = s.sender().poll(now) {
        if request.url.path().ends_with(".mpd") {
            mpd = Some(request.body.clone());
        }
        sent.push((request.url.path().to_owned(), request.body.clone()));
        s.sender()
            .on_response(request.id, &ResponseHead::new(StatusCode::OK), now);
    }
    (sent, mpd)
}

/// The objects of track `id` (`video1`) among `sent`.
fn pushed(sent: &[(String, Bytes)], id: &str) -> Pushed {
    let mut out = Pushed::default();
    let prefix = format!("/pp/{id}/");
    for (path, body) in sent {
        let Some(name) = path.strip_prefix(&prefix) else {
            continue;
        };
        let (stem, _) = name.split_once('.').unwrap();
        if stem == "init" {
            out.header = body.clone();
        } else {
            out.segments.push((stem.parse().unwrap(), body.clone()));
        }
    }
    out
}

fn events(s: &mut CmafSource) -> Vec<CmafSourceEvent> {
    std::iter::from_fn(|| s.next_event()).collect()
}

fn limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
}

/// `@duration` of the first Representation's SegmentTemplate.
fn nominal_ticks(mpd: &Bytes) -> u64 {
    let mpd = Mpd::parse_with(mpd, &limits()).unwrap();
    mpd.periods[0].adaptation_sets[0].representations[0]
        .segment
        .template
        .clone()
        .unwrap()
        .multi
        .duration
        .unwrap()
}

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).unwrap()
}

/// No decoder error, and every packet starts where the one before ended
/// or later (`gaps` of them later).
fn assert_decodes(who: &str, pushed: &Pushed, gaps: usize) {
    let Some(decoded) = ffmpeg_decode(who, &pushed.header, &pushed.bodies()) else {
        return;
    };
    assert_eq!(decoded.errors, "", "{who}: FFmpeg reported errors");
    assert_eq!(
        decoded.frames,
        decoded.packets.len(),
        "{who}: every packet decodes"
    );
    assert!(
        decoded.packets[0].2,
        "{who}: the track starts at a key frame"
    );
    let mut jumps = 0;
    for pair in decoded.packets.windows(2) {
        let (start, duration, _) = pair[0];
        assert!(
            pair[1].0 >= start + duration,
            "{who}: DTS goes back: {pair:?}"
        );
        jumps += usize::from(pair[1].0 > start + duration);
    }
    assert_eq!(jumps, gaps, "{who}: gaps in the decode timeline");
}

/// m6: a track announced after the session started is muxed and pushed,
/// and the manifest goes up again naming it (§6.2 item 16g).
#[test]
fn a_track_announced_later_is_pushed() {
    let who = "a_track_announced_later_is_pushed";
    let (Some(video), Some(mut audio)) = (track(0, who), track(1, who)) else {
        return;
    };
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let mut s = source(std::slice::from_ref(&video.spec));
    for sample in &video.samples {
        s.on_sample(video.spec.track_id, sample.clone(), at(0));
    }
    let (before, _) = drain(&mut s, at(0));
    assert!(
        before.iter().any(|(p, _)| p.starts_with("/pp/video")),
        "{before:?}"
    );
    s.on_tracks(&[video.spec.clone(), audio.spec.clone()], at(0));
    for sample in &audio.samples {
        s.on_sample(audio.spec.track_id, sample.clone(), at(0));
    }
    let (after, mpd) = drain(&mut s, at(0));
    assert!(
        after.iter().any(|(p, _)| p.starts_with("/pp/audio")),
        "{after:?}"
    );
    let mpd = Mpd::parse_with(&mpd.expect("the manifest again"), &limits()).unwrap();
    let ids: Vec<String> = mpd.periods[0]
        .adaptation_sets
        .iter()
        .map(|a| a.representations[0].id.clone())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
}

/// Review 3 M1: a session that starts in the middle of a GOP drops the
/// samples before the first sync sample, so the first CMAF fragment opens
/// on one and FFmpeg decodes the track without a reference error.
#[test]
fn a_video_track_that_starts_mid_gop_opens_on_a_sync_sample() {
    let who = "a_video_track_that_starts_mid_gop_opens_on_a_sync_sample";
    let Some(video) = track(0, who) else {
        return;
    };
    let mut s = source(std::slice::from_ref(&video.spec));
    for sample in &video.samples[20..] {
        s.on_sample(video.spec.track_id, sample.clone(), at(0));
    }
    s.finish(at(0));
    let (sent, _) = drain(&mut s, at(0));
    let video = pushed(&sent, "video1");
    assert!(video.segments.len() >= 3, "{}", video.segments.len());
    assert_decodes(who, &video, 0);
}

/// Review 3 M1 and M2, §6.2 item 18: samples lost in the middle of a GOP.
/// The track goes on at the next sync sample, the missing time is filled
/// with replacement content, every segment holding some of it is labelled
/// `slat` and no other is, the `mfhd` sequence and the decode timeline go on
/// unbroken, and FFmpeg decodes the result without an error.
#[test]
fn lost_video_is_filled_with_labelled_replacement_content() {
    let who = "lost_video_is_filled_with_labelled_replacement_content";
    let Some(video) = track(0, who) else {
        return;
    };
    let mut s = source(std::slice::from_ref(&video.spec));
    let id = video.spec.track_id;
    for sample in &video.samples[..70] {
        s.on_sample(id, sample.clone(), at(0));
    }
    s.on_lost(at(0));
    for sample in &video.samples[120..] {
        s.on_sample(id, sample.clone(), at(0));
    }
    s.finish(at(0));
    let scale = u64::from(video.spec.timescale.get());
    let lost = (dts(&video.samples[150]) - dts(&video.samples[70])) as u64;
    assert_eq!(
        events(&mut s),
        [CmafSourceEvent::Filled {
            track: id,
            duration: Duration::from_nanos(lost * 1_000_000_000 / scale),
        }]
    );
    let (sent, _) = drain(&mut s, at(0));
    let video_out = pushed(&sent, "video1");
    let sequences: Vec<u32> = video_out
        .segments
        .iter()
        .map(|(_, b)| mfhd_sequence(b))
        .collect();
    let expected: Vec<u32> = (1..=sequences.len() as u32).collect();
    assert_eq!(sequences, expected);
    let slate: Vec<bool> = video_out
        .segments
        .iter()
        .map(|(_, b)| styp_lists(b, b"slat"))
        .collect();
    let epoch = WALL as u64 * scale;
    for ((_, body), slate) in video_out.segments.iter().zip(&slate) {
        let start = tfdt(body) - epoch;
        let touches_the_loss = start < 6 * scale && start + 2 * scale > 28 * scale / 10;
        assert_eq!(*slate, touches_the_loss, "segment at {start}");
    }
    assert!(
        slate.iter().any(|s| *s) && !slate.iter().all(|s| *s),
        "{slate:?}"
    );
    assert_decodes(who, &video_out, 0);
}

/// Review 3 M2, §6.2 items 10 and 11: a loss that is not filled (here the
/// bound is zero) stays visible. The fragment after it carries the decode
/// time its first sample really has, the `mfhd` sequence goes on by one
/// across it, and every segment's number is the one its `tfdt` names. A
/// sender that numbered the segment after the loss "one more than the last"
/// fails this.
#[test]
fn an_unfilled_loss_is_a_jump_in_tfdt_and_in_the_segment_number() {
    let who = "an_unfilled_loss_is_a_jump_in_tfdt_and_in_the_segment_number";
    let (Some(video), Some(mut audio)) = (track(0, who), track(1, who)) else {
        return;
    };
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let specs = [video.spec.clone(), audio.spec.clone()];
    let mut s = source_with(&specs, CmafNaming::Manifest, Duration::ZERO);
    let (v, a) = (video.spec.track_id, audio.spec.track_id);
    let audio_scale = i64::from(audio.spec.timescale.get());
    let audio_cut = |seconds: i64| {
        audio
            .samples
            .iter()
            .position(|x| dts(x) >= seconds * audio_scale)
            .unwrap()
    };
    for sample in &video.samples[..70] {
        s.on_sample(v, sample.clone(), at(0));
    }
    for sample in &audio.samples[..audio_cut(3)] {
        s.on_sample(a, sample.clone(), at(0));
    }
    s.on_lost(at(0));
    for sample in &video.samples[120..] {
        s.on_sample(v, sample.clone(), at(0));
    }
    for sample in &audio.samples[audio_cut(5)..] {
        s.on_sample(a, sample.clone(), at(0));
    }
    s.finish(at(0));
    let seen = events(&mut s);
    assert!(
        seen.iter().any(|e| matches!(
            e,
            CmafSourceEvent::Discontinuity { track, missing } if *track == v
                && *missing == Duration::from_millis(3200)
        )),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|e| matches!(e, CmafSourceEvent::Discontinuity { track, .. } if *track == a)),
        "{seen:?}"
    );
    let (sent, mpd) = drain(&mut s, at(0));
    let ticks = nominal_ticks(&mpd.unwrap());
    let scale = u64::from(video.spec.timescale.get());
    let epoch = WALL as u64 * scale;
    let video_out = pushed(&sent, "video1");
    let starts: Vec<u64> = video_out
        .segments
        .iter()
        .map(|(_, b)| tfdt(b) - epoch)
        .collect();
    assert_eq!(starts, [0, 2 * scale, 6 * scale], "the loss is a jump");
    let numbers: Vec<u64> = video_out.segments.iter().map(|(n, _)| *n).collect();
    let first = epoch / ticks + 1;
    assert_eq!(numbers, [first, first + 1, first + 3]);
    for (number, body) in &video_out.segments {
        assert_eq!(*number, tfdt(body) / ticks + 1);
        assert!(!styp_lists(body, b"slat"));
    }
    let sequences: Vec<u32> = video_out
        .segments
        .iter()
        .map(|(_, b)| mfhd_sequence(b))
        .collect();
    assert_eq!(sequences, [1, 2, 3], "the sequence goes on across the loss");
    assert_decodes(who, &video_out, 1);
    let audio_out = pushed(&sent, "audio2");
    let audio_epoch = WALL as u64 * audio_scale as u64;
    let resumed = audio_out
        .segments
        .iter()
        .map(|(_, b)| tfdt(b) - audio_epoch)
        .find(|t| *t >= 3 * audio_scale as u64)
        .expect("audio after the loss");
    assert_eq!(
        resumed,
        dts(&audio.samples[audio_cut(5)]) as u64,
        "audio resumes at its own decode time"
    );
    assert_decodes(&format!("{who}-audio"), &audio_out, 1);
}

/// §6.2 item 16e: media time counts from the Unix epoch. The first sample
/// sits at the wall-clock time it arrived at, both tracks share that
/// offset, and a source timeline that starts again is anchored again while
/// the `mfhd` sequence and the numbers go on.
#[test]
fn media_time_is_anchored_to_the_epoch() {
    let who = "media_time_is_anchored_to_the_epoch";
    let (Some(video), Some(mut audio)) = (track(0, who), track(1, who)) else {
        return;
    };
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let specs = [video.spec.clone(), audio.spec.clone()];
    let mut s = source_with(&specs, CmafNaming::Manifest, Duration::ZERO);
    let (v, a) = (video.spec.track_id, audio.spec.track_id);
    let feed = |s: &mut CmafSource, now: Instant| {
        for sample in &video.samples {
            s.on_sample(v, sample.clone(), now);
        }
        for sample in &audio.samples {
            s.on_sample(a, sample.clone(), now);
        }
    };
    feed(&mut s, at(0));
    let (mut sent, mpd) = drain(&mut s, at(0));
    s.on_discontinuity(at(20_000));
    feed(&mut s, at(20_000));
    s.finish(at(20_000));
    sent.extend(drain(&mut s, at(20_000)).0);
    let ticks = nominal_ticks(&mpd.unwrap());
    let scale = u64::from(video.spec.timescale.get());
    let video_out = pushed(&sent, "video1");
    let starts: Vec<u64> = video_out.segments.iter().map(|(_, b)| tfdt(b)).collect();
    assert_eq!(
        starts[0],
        WALL as u64 * scale,
        "the first sample is at WALL"
    );
    let again = (WALL as u64 + 20) * scale;
    assert!(
        starts.contains(&again),
        "re-anchored at WALL + 20 s: {starts:?}"
    );
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    for (number, body) in &video_out.segments {
        assert_eq!(*number, tfdt(body) / ticks + 1);
    }
    let sequences: Vec<u32> = video_out
        .segments
        .iter()
        .map(|(_, b)| mfhd_sequence(b))
        .collect();
    let expected: Vec<u32> = (1..=sequences.len() as u32).collect();
    assert_eq!(sequences, expected);
    let audio_out = pushed(&sent, "audio2");
    let audio_scale = u64::from(audio.spec.timescale.get());
    let first_audio = tfdt(&audio_out.segments[0].1);
    let offset = dts(&audio.samples[0]) as u64 * 1000 / audio_scale;
    assert_eq!(
        first_audio * 1000 / audio_scale,
        WALL as u64 * 1000 + offset,
        "audio keeps its place against video"
    );
}

/// 25 fps samples with a sync sample every `gop` of them, `count` in all,
/// starting at sample `from`.
fn synthetic(scale: u32, gop: usize, from: usize, count: usize) -> Vec<Sample> {
    let frame = scale / 25;
    (from..from + count)
        .map(|n| {
            let t = n as i64 * i64::from(frame);
            Sample::new(
                Bytes::from_static(&[0, 0, 0, 1, 0x65]),
                Some(t),
                Some(t),
                Some(frame),
                n % gop == 0,
            )
            .unwrap()
        })
        .collect()
}

/// Review 3 M3: with a 2.4 s GOP and a 2 s target every fragment is 2.4 s
/// long. Each pushed number is still the one its `tfdt` names, for the
/// whole session and for a session that starts mid-GOP; a sender that
/// numbered "one more than the last" is 0.4 s further off with every
/// segment.
#[test]
fn segment_numbers_follow_tfdt_when_the_gop_is_not_the_target() {
    let who = "segment_numbers_follow_tfdt_when_the_gop_is_not_the_target";
    let Some(video) = track(0, who) else {
        return;
    };
    let scale = video.spec.timescale.get();
    for from in [0, 20] {
        let mut s = source(std::slice::from_ref(&video.spec));
        for sample in synthetic(scale, 60, from, 3000) {
            s.on_sample(video.spec.track_id, sample, at(0));
        }
        let (sent, mpd) = drain(&mut s, at(0));
        let ticks = nominal_ticks(&mpd.unwrap());
        assert_eq!(ticks, 2 * u64::from(scale));
        let out = pushed(&sent, "video1");
        assert!(out.segments.len() >= 45, "{}", out.segments.len());
        let mut last = 0;
        for (number, body) in &out.segments {
            assert_eq!(*number, tfdt(body) / ticks + 1, "from {from}");
            assert!(*number > last, "numbers go up: {number} after {last}");
            last = *number;
        }
        let span = tfdt(&out.segments.last().unwrap().1) - tfdt(&out.segments[0].1);
        assert_eq!(
            span,
            (out.segments.len() as u64 - 1) * 24 * u64::from(scale) / 10,
            "2.4 s fragments"
        );
    }
}

/// Review 3 m4: a track no CMAF track type carries is reported once, not
/// every time the host repeats the track set.
#[test]
fn a_track_that_is_not_carried_is_reported_once() {
    let who = "a_track_that_is_not_carried_is_reported_once";
    let Some(video) = track(0, who) else {
        return;
    };
    let mut text = video.spec.clone();
    text.track_id = broadcast_core::ids::TrackId::new(9);
    text.config = transmux::CodecConfig::Subtitle {
        format: transmux::ir::SubtitleFormat::Teletext,
        sample_entry: None,
    };
    let specs = [video.spec.clone(), text.clone()];
    let mut s = source(&specs);
    for _ in 0..5 {
        s.on_tracks(&specs, at(0));
    }
    assert_eq!(
        events(&mut s),
        [CmafSourceEvent::TrackSkipped {
            track: text.track_id
        }]
    );
}

/// Review 3 m8: a track whose setup changes, and whose decode times start
/// again, goes on under its name: no object is uploaded twice, the `mfhd`
/// sequence and `tfdt` keep going up.
#[test]
fn a_changed_track_goes_on_without_reusing_a_number() {
    let who = "a_changed_track_goes_on_without_reusing_a_number";
    let Some(video) = track(0, who) else {
        return;
    };
    let id = video.spec.track_id;
    let mut s = source(std::slice::from_ref(&video.spec));
    for sample in &video.samples {
        s.on_sample(id, sample.clone(), at(0));
    }
    let mut changed = video.spec.clone();
    changed.hdr10plus = !changed.hdr10plus;
    s.on_tracks(std::slice::from_ref(&changed), at(1000));
    for sample in &video.samples {
        s.on_sample(id, sample.clone(), at(1000));
    }
    s.finish(at(1000));
    let (sent, _) = drain(&mut s, at(1000));
    let out = pushed(&sent, "video1");
    assert_eq!(out.segments.len(), 8, "four segments each side");
    let mut numbers: Vec<u64> = out.segments.iter().map(|(n, _)| *n).collect();
    numbers.dedup();
    assert_eq!(numbers.len(), 8, "no number is used twice");
    let starts: Vec<u64> = out.segments.iter().map(|(_, b)| tfdt(b)).collect();
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    let sequences: Vec<u32> = out.segments.iter().map(|(_, b)| mfhd_sequence(b)).collect();
    assert_eq!(sequences, (1..=8).collect::<Vec<u32>>());
}

/// Review 3 m9, §6.2 item 19: the end of the session sends each track's
/// open fragment, labelled `lmsg`; a track that leaves the stream ends the
/// same way, and its objects still go up.
#[test]
fn the_open_fragment_goes_up_as_the_last_segment() {
    let who = "the_open_fragment_goes_up_as_the_last_segment";
    let (Some(video), Some(mut audio)) = (track(0, who), track(1, who)) else {
        return;
    };
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let specs = [video.spec.clone(), audio.spec.clone()];
    let mut s = source(&specs);
    for sample in &video.samples {
        s.on_sample(video.spec.track_id, sample.clone(), at(0));
    }
    for sample in &audio.samples {
        s.on_sample(audio.spec.track_id, sample.clone(), at(0));
    }
    s.on_tracks(std::slice::from_ref(&video.spec), at(0));
    s.finish(at(0));
    assert!(!s.sender().is_idle());
    let (sent, _) = drain(&mut s, at(0));
    assert!(s.sender().is_idle());
    for (id, track) in [("video1", &video), ("audio2", &audio)] {
        let out = pushed(&sent, id);
        let last: Vec<bool> = out
            .segments
            .iter()
            .map(|(_, b)| styp_lists(b, b"lmsg"))
            .collect();
        assert_eq!(last.iter().filter(|l| **l).count(), 1, "{id}: {last:?}");
        assert_eq!(last.last(), Some(&true), "{id}: the last one");
        let Some(decoded) = ffmpeg_decode(&format!("{who}-{id}"), &out.header, &out.bodies())
        else {
            continue;
        };
        assert_eq!(decoded.errors, "", "{id}");
        assert_eq!(
            decoded.packets.len(),
            track.samples.len(),
            "{id}: all of it"
        );
    }
}

/// §6.9: one segment duration for every track, the boundaries together.
/// With video and audio interleaved as a live source delivers them, from
/// the middle of a GOP, the audio track starts where the video does and
/// each audio segment starts at the first audio frame from a video
/// boundary on (the DASH-IF reference receiver numbers a track's segments
/// by those times and refuses two that fall in one interval).
#[test]
fn audio_segments_start_where_the_video_segments_do() {
    let who = "audio_segments_start_where_the_video_segments_do";
    let (Some(video), Some(mut audio)) = (track(0, who), track(1, who)) else {
        return;
    };
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let specs = [video.spec.clone(), audio.spec.clone()];
    let mut s = source(&specs);
    let (vs, as_) = (
        i128::from(video.spec.timescale.get()),
        i128::from(audio.spec.timescale.get()),
    );
    let mut order: Vec<(i128, bool, &Sample)> = video.samples[20..]
        .iter()
        .map(|x| (i128::from(dts(x)) * as_, true, x))
        .chain(
            audio
                .samples
                .iter()
                .map(|x| (i128::from(dts(x)) * vs, false, x)),
        )
        .collect();
    order.sort_by_key(|(at, video, _)| (*at, !*video));
    for (_, is_video, sample) in order {
        let id = if is_video {
            video.spec.track_id
        } else {
            audio.spec.track_id
        };
        s.on_sample(id, sample.clone(), at(0));
    }
    s.finish(at(0));
    let (sent, _) = drain(&mut s, at(0));
    let seconds = |out: &Pushed, scale: i128| -> Vec<f64> {
        out.segments
            .iter()
            .map(|(_, b)| (i128::from(tfdt(b)) - i128::from(WALL) * scale) as f64 / scale as f64)
            .collect()
    };
    let video_starts = seconds(&pushed(&sent, "video1"), vs);
    let audio_out = pushed(&sent, "audio2");
    let audio_starts = seconds(&audio_out, as_);
    assert_eq!(video_starts.len(), 3, "{video_starts:?}");
    assert_eq!(audio_starts.len(), video_starts.len(), "{audio_starts:?}");
    let frame = 1024.0 / as_ as f64;
    for (v, a) in video_starts.iter().zip(&audio_starts) {
        assert!(*a >= *v && *a < *v + frame, "audio {a} against video {v}");
    }
    assert_decodes(&format!("{who}-audio"), &audio_out, 0);
}

/// A source timeline that wraps mid-segment leaves a one-frame fragment
/// open. Flushing it at the hand-off puts a second fragment in the same
/// nominal segment: a receiver that numbers by decode time refuses the
/// repeated number. Hold the sliver instead, so every fragment that goes
/// up starts a new segment and `tfdt` stays continuous.
#[test]
fn a_wrap_mid_segment_does_not_emit_two_fragments_in_one_segment() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let collected = test_harness::collect::media_from_ts(&ts).expect("demux");
    let Some(audio) = collected.tracks.iter().find(|t| !t.spec.config.is_video()) else {
        return;
    };
    let config = CmafSenderConfig::new(
        url::Url::parse("http://h/pp/").unwrap(),
        CmafNaming::Manifest,
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .unwrap();
    let target = Duration::from_millis(500);
    let mut s = CmafSource::new(
        config,
        std::slice::from_ref(&audio.spec),
        target,
        Duration::ZERO,
        isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        jiff::Timestamp::from_second(0).unwrap(),
        at(0),
    );
    let track_id = audio.spec.track_id;
    let frame = 1024_i64;
    let sample = |index: i64| {
        Sample::new(
            vec![0u8; 8],
            Some(index * frame),
            Some(index * frame),
            Some(frame as u32),
            false,
        )
        .expect("sample")
    };
    for index in 0..30 {
        s.on_sample(track_id, sample(index), at((index as u64) * 21));
    }
    let (first, _) = drain(&mut s, at(630));
    s.on_lost(at(630));
    for index in 31..90 {
        s.on_sample(track_id, sample(index), at((index as u64) * 21));
    }
    let (middle, _) = drain(&mut s, at(1_890));
    s.finish(at(1_890));
    let (later, _) = drain(&mut s, at(1_890));
    let later: Vec<_> = middle.into_iter().chain(later).collect();
    let sent: Vec<_> = first.into_iter().chain(later).collect();
    let ticks = u64::from(audio.spec.timescale.get());
    let out = pushed(&sent, "audio2");
    let starts: Vec<u64> = out.segments.iter().map(|(_, b)| tfdt(b)).collect();
    let numbers: Vec<u64> = starts.iter().map(|start| start / ticks + 1).collect();
    assert!(
        numbers.windows(2).all(|w| w[0] < w[1]),
        "one segment per nominal number: {numbers:?}"
    );
    assert!(
        starts.windows(2).all(|w| w[1] - w[0] >= 1024),
        "no one-frame segment: {starts:?}"
    );
}

/// #4976: a looped source wraps with its audio a frame ahead of its video,
/// so after the hand-off the audio's first frame is cut off by the video's
/// first boundary. Held back, that sliver goes up with the next fragment;
/// but when it fell just before a whole second it was sent on its own, and
/// the DASH-IF reference receiver, which numbers by the nearest segment
/// boundary, refused the next fragment as a repeated number ("sequence
/// number not increasing"). Whatever the wall-clock phase the session
/// started at, no audio segment but the last is a sliver.
#[test]
fn a_sliver_at_a_wrap_never_goes_up_on_its_own() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let collected = test_harness::collect::media_from_ts(&ts).expect("demux");
    let video = collected
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video");
    let mut audio = collected
        .tracks
        .iter()
        .find(|t| !t.spec.config.is_video())
        .expect("audio")
        .clone();
    audio.spec.track_id = broadcast_core::ids::TrackId::new(2);
    let target = Duration::from_millis(500);
    let (vs, as_) = (
        i128::from(video.spec.timescale.get()),
        i128::from(audio.spec.timescale.get()),
    );
    let mut order: Vec<(i128, bool, &Sample)> = video
        .samples
        .iter()
        .map(|x| (i128::from(dts(x)) * 1000 / vs, true, x))
        .chain(
            audio
                .samples
                .iter()
                .map(|x| (i128::from(dts(x)) * 1000 / as_, false, x)),
        )
        .collect();
    order.sort_by_key(|(ms, video, _)| (*ms, !*video));
    let first = order[0].0;
    let span = order.last().unwrap().0 - first;
    let passes = 5_i128;
    let mut slivers = Vec::new();
    for phase in (0..1000).step_by(3) {
        let config = CmafSenderConfig::new(
            url::Url::parse("http://h/pp/").unwrap(),
            CmafNaming::Manifest,
            "ua",
            SenderTimings::for_profile(broadcast_core::Profile::Server),
            SenderLimits::for_profile(broadcast_core::Profile::Server),
        )
        .unwrap();
        let specs = [video.spec.clone(), audio.spec.clone()];
        let wall = jiff::Timestamp::from_millisecond(WALL * 1000 + phase).unwrap();
        let mut s = CmafSource::new(
            config,
            &specs,
            target,
            Duration::ZERO,
            isobmff::Limits::for_profile(broadcast_core::Profile::Server),
            wall,
            at(0),
        );
        let mut sent = Vec::new();
        for pass in 0..passes {
            let base = pass * span;
            if pass > 0 {
                s.on_discontinuity(at(base as u64));
            }
            for (ms, is_video, sample) in &order {
                let now = at((base + ms - first) as u64);
                let id = if *is_video {
                    video.spec.track_id
                } else {
                    audio.spec.track_id
                };
                s.on_sample(id, (*sample).clone(), now);
                sent.extend(drain(&mut s, now).0);
            }
        }
        s.finish(at((passes * span) as u64));
        sent.extend(drain(&mut s, at((passes * span) as u64)).0);
        let starts: Vec<u64> = pushed(&sent, "audio2")
            .segments
            .iter()
            .map(|(_, b)| tfdt(b))
            .collect();
        let shortest = (target / 2).as_micros() * as_ as u128 / 1_000_000;
        if starts
            .windows(2)
            .any(|w| u128::from(w[1] - w[0]) < shortest)
        {
            slivers.push((phase, starts));
        }
    }
    assert!(
        slivers.is_empty(),
        "{} phases sent a sliver on its own, first: {:?}",
        slivers.len(),
        slivers.first()
    );
}

/// The `tfdt` of every fragment in an uploaded segment.
fn fragment_starts(segment: &[u8]) -> Vec<u64> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for item in isobmff::BoxIter::new(segment).filter_map(Result::ok) {
        let size = item.header.size as usize;
        if item.header.box_type.is(b"moof") {
            starts.push(tfdt(&segment[offset..offset + size]));
        }
        offset += size;
    }
    starts
}

/// #4989: a fragment held back at a signalled discontinuity never goes up
/// together with the first fragment of the new timeline, even when that
/// one starts less than half a target later. With 1 s GOPs and a 2 s
/// target the video is cut at 2 s; three frames of the next fragment are
/// open when the source's timeline starts again, and the new timeline is
/// anchored 200 ms after the old one ended. No uploaded segment holds
/// fragments from both sides of the jump, and the old timeline's
/// three-frame tail does not go up on its own either: it goes up with the
/// fragment before it (#4976).
#[test]
fn a_held_fragment_never_merges_across_a_signalled_discontinuity() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let collected = test_harness::collect::media_from_ts(&ts).expect("demux");
    let video = collected
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video");
    let scale = video.spec.timescale.get();
    let id = video.spec.track_id;
    let mut s = source_with(
        std::slice::from_ref(&video.spec),
        CmafNaming::Manifest,
        Duration::ZERO,
    );
    let before = 53_u64;
    let jump = 200_u64;
    for (n, sample) in synthetic(scale, 25, 0, before as usize)
        .into_iter()
        .enumerate()
    {
        s.on_sample(id, sample, at(n as u64 * 40));
    }
    let (mut sent, _) = drain(&mut s, at(before * 40));
    s.on_discontinuity(at(before * 40));
    let resumed = before * 40 + jump;
    for (n, sample) in synthetic(scale, 25, 0, 100).into_iter().enumerate() {
        s.on_sample(id, sample, at(resumed + n as u64 * 40));
    }
    let end = resumed + 100 * 40;
    s.finish(at(end));
    sent.extend(drain(&mut s, at(end)).0);
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, CmafSourceEvent::Discontinuity { .. })),
        "the jump is a discontinuity"
    );
    let ticks = |ms: u64| WALL as u64 * u64::from(scale) + ms * u64::from(scale) / 1000;
    let seam = ticks(resumed);
    let out = pushed(&sent, "video1");
    let fragments: Vec<Vec<u64>> = out
        .segments
        .iter()
        .map(|(_, b)| fragment_starts(b))
        .collect();
    assert!(
        fragments.iter().any(|f| f.contains(&ticks(2000))),
        "the old timeline's tail went up: {fragments:?}"
    );
    assert!(
        fragments.iter().any(|f| f.first() == Some(&seam)),
        "the new timeline starts a segment: {fragments:?}"
    );
    for f in &fragments {
        assert!(
            f.iter().all(|t| *t < seam) || f.iter().all(|t| *t >= seam),
            "a segment holds the jump: {fragments:?}"
        );
    }
    let starts: Vec<u64> = fragments.iter().map(|f| f[0]).collect();
    let shortest = u64::from(scale) * (TARGET / 2).as_millis() as u64 / 1000;
    assert!(
        starts[..starts.len() - 1]
            .windows(2)
            .all(|w| w[1] - w[0] >= shortest),
        "no sliver goes up on its own: {fragments:?}"
    );
}

/// #4989: a held segment that already took a sliver (the #4976 merge) does
/// not also take the tail that ends the old timeline: a segment is one
/// fragment and at most one sliver. A 0.92 s sliver goes up with the 2 s
/// fragment after it; taking the 0.12 s tail of that timeline as well would
/// make 3.04 s, past one and a half targets, so the tail goes up on its own.
#[test]
fn a_segment_never_takes_a_second_sliver() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let collected = test_harness::collect::media_from_ts(&ts).expect("demux");
    let video = collected
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video");
    let scale = video.spec.timescale.get();
    let id = video.spec.track_id;
    let mut s = source_with(
        std::slice::from_ref(&video.spec),
        CmafNaming::Manifest,
        Duration::ZERO,
    );
    let frames = synthetic(scale, 1, 0, 200);
    let mut feed = |s: &mut CmafSource, range: std::ops::Range<usize>| {
        for n in range {
            s.on_sample(id, frames[n].clone(), at(n as u64 * 40));
        }
    };
    feed(&mut s, 0..73);
    s.on_lost(at(73 * 40));
    feed(&mut s, 74..127);
    let (mut sent, _) = drain(&mut s, at(127 * 40));
    s.on_discontinuity(at(127 * 40));
    let resumed = 127 * 40 + 200;
    for (n, sample) in synthetic(scale, 1, 0, 100).into_iter().enumerate() {
        let now = at(resumed + n as u64 * 40);
        s.on_sample(id, sample, now);
        sent.extend(drain(&mut s, now).0);
    }
    let end = resumed + 100 * 40;
    s.finish(at(end));
    sent.extend(drain(&mut s, at(end)).0);
    let out = pushed(&sent, "video1");
    let fragments: Vec<Vec<u64>> = out
        .segments
        .iter()
        .map(|(_, b)| fragment_starts(b))
        .collect();
    let ticks = |ms: u64| WALL as u64 * u64::from(scale) + ms * u64::from(scale) / 1000;
    assert!(
        fragments.contains(&vec![ticks(2000), ticks(2960)]),
        "the sliver went up with the fragment after it: {fragments:?}"
    );
    assert!(
        fragments.contains(&vec![ticks(4960)]),
        "the old timeline's tail went up on its own: {fragments:?}"
    );
    let limit = u64::from(scale) * (TARGET + TARGET / 2).as_millis() as u64 / 1000;
    for pair in fragments.windows(2) {
        assert!(
            pair[1][0] - pair[0][0] <= limit,
            "a segment passes 1.5 targets: {fragments:?}"
        );
    }
}
