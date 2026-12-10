//! The Interface-1 producer over ffmpeg's tracks (#4882, review m6, m9).

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_core::stage::Instant;
use broadcast_dash::Mpd;
use bytes::Bytes;
use dash_runtime::ingest::cmaf_sender::{CmafNaming, CmafSenderConfig};
use dash_runtime::ingest::cmaf_source::CmafSource;
use dash_runtime::ingest::interface2::sender::{ResponseHead, SenderLimits, SenderTimings};
use http::StatusCode;
use test_harness::collect::{CollectMode, CollectedTrack, media_from_mp4};

const TARGET: Duration = Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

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

fn source(specs: &[transmux::TrackSpec]) -> CmafSource {
    let config = CmafSenderConfig::new(
        url::Url::parse("http://h/pp/").unwrap(),
        CmafNaming::Manifest,
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .unwrap();
    CmafSource::new(
        config,
        specs,
        TARGET,
        isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        at(0),
    )
}

/// Answer every due request 200; the paths and the last MPD.
fn drain(s: &mut CmafSource, now: Instant) -> (Vec<String>, Option<Bytes>) {
    let (sent, mpd) = drain_bodies(s, now);
    (sent.into_iter().map(|(p, _)| p).collect(), mpd)
}

fn drain_bodies(s: &mut CmafSource, now: Instant) -> (Vec<(String, Bytes)>, Option<Bytes>) {
    let mut paths = Vec::new();
    let mut mpd = None;
    while let Some(request) = s.sender().poll(now) {
        if request.url.path().ends_with(".mpd") {
            mpd = Some(request.body.clone());
        }
        paths.push((request.url.path().to_owned(), request.body.clone()));
        s.sender()
            .on_response(request.id, &ResponseHead::new(StatusCode::OK), now);
    }
    (paths, mpd)
}

fn limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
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
        before.iter().any(|p| p.starts_with("/pp/video")),
        "{before:?}"
    );
    s.on_tracks(&[video.spec.clone(), audio.spec.clone()], at(0));
    for sample in &audio.samples {
        s.on_sample(audio.spec.track_id, sample.clone(), at(0));
    }
    let (after, mpd) = drain(&mut s, at(0));
    assert!(
        after.iter().any(|p| p.starts_with("/pp/audio")),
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

/// m6: samples lost before the source are a discontinuity: the muxer is
/// told and the next segment is numbered from its own decode time, so every
/// segment's number agrees with its `tfdt` across the loss.
#[test]
fn segment_numbers_follow_the_decode_time_across_lost_samples() {
    let who = "segment_numbers_follow_the_decode_time_across_lost_samples";
    let Some(video) = track(0, who) else {
        return;
    };
    let mut s = source(std::slice::from_ref(&video.spec));
    let dts = |x: &transmux::Sample| x.timing.and_then(|t| t.dts()).unwrap();
    let scale = i64::from(video.spec.timescale.get());
    let first = dts(&video.samples[0]);
    let resume = video
        .samples
        .iter()
        .position(|x| x.flags.is_sync && dts(x) >= first + 2 * 2 * scale)
        .expect("a key frame two segments in");
    let second = video.samples[1..]
        .iter()
        .position(|x| x.flags.is_sync)
        .map(|i| i + 1)
        .unwrap();
    for sample in &video.samples[..second] {
        s.on_sample(video.spec.track_id, sample.clone(), at(0));
    }
    s.on_lost(at(0));
    for sample in &video.samples[resume..] {
        s.on_sample(video.spec.track_id, sample.clone(), at(0));
    }
    let (sent, mpd) = drain_bodies(&mut s, at(0));
    let mpd = Mpd::parse_with(&mpd.unwrap(), &limits()).unwrap();
    let template = mpd.periods[0].adaptation_sets[0].representations[0]
        .segment
        .template
        .clone()
        .unwrap();
    let ticks = template.multi.duration.unwrap();
    let segments: Vec<(u64, u64)> = sent
        .iter()
        .filter_map(|(p, body)| {
            let n = p.strip_prefix("/pp/video1/")?.strip_suffix(".m4s")?;
            Some((n.parse().ok()?, crate::common::tfdt(body)))
        })
        .collect();
    assert!(segments.len() >= 2, "{sent:?}");
    for (number, decode) in segments {
        assert_eq!(number, decode / ticks + 1, "segment {number} at {decode}");
    }
}
