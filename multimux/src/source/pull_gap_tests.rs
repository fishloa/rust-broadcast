//! Audio against video in what a route serves when a pulled source has no media of one of them for a
//! while (issue #5260).
//!
//! A real [`Session`] of each pull plays a live origin held in memory, on a virtual clock, through the
//! production ingest into the route, and the times are read from the segments the route publishes.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use broadcast_client::{Action, Session};
use broadcast_core::stage::Instant;
use media_plane::ingress::{HandshakePolicy, IngestDriver};
use media_plane::trunk::{SegmentCursor, SegmentCursorItem};
use test_harness::collect::{
    CollectMode, Collected, cmaf_from_media, media_from_mp4, media_from_ts,
};
use test_harness::smooth_live;
use test_harness::values::nz;
use transmux::{Container, Sample, TrackSpec};

use crate::route::{RouteConfig, RouteHandle};
use crate::source::client_host::EventIngest;
use crate::source::{DriverProgress, advance_route};

const SECOND_US: i64 = 1_000_000;
const CHUNK_S: i64 = 2;
/// The first chunk the origin lists when the pull starts.
const FIRST: i64 = 100;
const LISTED: i64 = 6;
/// The first chunk a track loses.
const LOST: i64 = FIRST + 12;
const CHUNKS: i64 = 50;
const UNIX_START_S: i64 = 1_800_000_000;
const RING: usize = 1 << 14;
/// Less than one frame of either track.
const IN_SYNC_S: f64 = 0.045;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pull {
    /// fMP4 with the audio in a playlist of its own.
    Hls,
    Dash,
    Smooth,
}

/// Chunks of [`CHUNK_S`] seconds of the committed capture on a regular grid, each opened by a key
/// frame.
struct Chunk {
    media: Collected,
}

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn shown_s(sample: &Sample, spec: &TrackSpec) -> f64 {
    let pts = sample.timing.and_then(|t| t.pts()).expect("a time");
    pts as f64 / f64::from(spec.timescale.get())
}

const FRAMES: i64 = 25 * CHUNK_S;

/// The one chunk every chunk is made of: whole pictures, and the audio frames that start in it.
fn chunk(number: i64, video: bool) -> Chunk {
    static MEDIA: std::sync::OnceLock<Collected> = std::sync::OnceLock::new();
    let media = MEDIA
        .get_or_init(|| media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux"));
    let mut media = media.clone();
    media.tracks.retain(|t| t.spec.config.is_video() == video);
    let track = &mut media.tracks[0];
    let scale = i64::from(track.spec.timescale.get());
    let (step, grid) = if video {
        let step = scale / 25;
        (step, (number * FRAMES)..((number + 1) * FRAMES))
    } else {
        let rate = i64::from(track.spec.config.audio_sample_rate().expect("a rate"));
        let step = 1024 * scale / rate;
        let at = |n: i64| (n * CHUNK_S * scale + step - 1) / step;
        (step, at(number)..at(number + 1))
    };
    let key = track.samples.iter().position(|s| s.flags.is_sync);
    let from = track.samples[key.expect("a key frame")..].to_vec();
    track.samples = grid
        .zip(from)
        .map(|(n, mut sample)| {
            let shown_after = sample.timing.and_then(|t| t.pts()).expect("timed") - dts(&sample);
            let shown_after = if video { shown_after } else { 0 };
            let at = Some(n * step);
            let lasts = Some(u32::try_from(step).expect("fits"));
            let timed = Sample::new(vec![0], at, Some(n * step + shown_after), lasts, true);
            sample.timing = timed.expect("valid timing").timing;
            sample
        })
        .collect();
    Chunk { media }
}

const TFDT_TIME: usize = 8;

impl Chunk {
    fn cmaf(&self) -> (Vec<u8>, Vec<u8>) {
        let start = dts(&self.media.tracks[0].samples[0]);
        let out = cmaf_from_media(&self.media, Duration::from_secs(3_600)).expect("cmaf");
        let [segment] = &out.media_segments[..] else {
            panic!("one segment per chunk");
        };
        let mut segment = segment.clone();
        let at = segment.windows(4).position(|w| w == b"tfdt").expect("tfdt") + TFDT_TIME;
        segment[at..at + size_of::<i64>()].copy_from_slice(&start.to_be_bytes());
        (out.init_segment, segment)
    }
}

struct Origin {
    pull: Pull,
    /// Chunks the origin does not have, of the video and of the audio.
    lost: [Range<i64>; 2],
}

impl Origin {
    fn edge(now_us: i64) -> i64 {
        (FIRST + LISTED + now_us / (CHUNK_S * SECOND_US)).min(FIRST + CHUNKS)
    }

    fn has(&self, video: bool, number: i64) -> bool {
        !self.lost[usize::from(!video)].contains(&number)
    }

    fn serve(&self, path: &str, now_us: i64) -> Option<Vec<u8>> {
        let listed = Self::edge(now_us) - LISTED..Self::edge(now_us);
        if self.pull == Pull::Smooth {
            return self.smooth(path, listed);
        }
        let name = path.rsplit('/').next()?;
        if name == "live.mpd" {
            return Some(mpd(&listed, now_us).into_bytes());
        }
        if name == "live.m3u8" {
            return Some(MASTER.as_bytes().to_vec());
        }
        let (kind, rest) = name.split_once('-')?;
        let video = kind == "v";
        if rest == "media.m3u8" {
            return Some(media_playlist(kind, &listed).into_bytes());
        }
        if rest == "init.mp4" {
            return Some(chunk(FIRST, video).cmaf().0);
        }
        let number: i64 = rest.strip_suffix(".m4s")?.parse().ok()?;
        (listed.contains(&number) && self.has(video, number)).then(|| chunk(number, video).cmaf().1)
    }

    /// The fixture's fragments hold one second.
    fn smooth(&self, path: &str, listed: Range<i64>) -> Option<Vec<u8>> {
        let to = |n: i64| u64::try_from(n * CHUNK_S).expect("positive");
        let Some((stream, start)) = smooth_live::requested(path) else {
            let run = to(listed.start)..to(listed.end);
            return Some(smooth_live::manifest(&[run.clone(), run], [1; 2], true));
        };
        let number = i64::try_from(start / smooth_live::TICKS_PER_SECOND).ok()? / CHUNK_S;
        let video = stream == smooth_live::VIDEO;
        (listed.contains(&number) && self.has(video, number))
            .then(|| smooth_live::fragment(stream, start))
    }

    /// When the media of one track that the origin has is shown, in order.
    fn media(&self, video: bool) -> Vec<f64> {
        let numbers = (FIRST..FIRST + CHUNKS).filter(|n| self.has(video, *n));
        let mut out = Vec::new();
        for number in numbers {
            let chunk = chunk(number, video);
            let track = &chunk.media.tracks[0];
            out.extend(track.samples.iter().map(|s| shown_s(s, &track.spec)));
        }
        out
    }
}

const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:7\n\
    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"a\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a-media.m3u8\"\n\
    #EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d400d,mp4a.40.2\",AUDIO=\"a\"\nv-media.m3u8\n";

fn media_playlist(kind: &str, listed: &Range<i64>) -> String {
    let mut out = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{CHUNK_S}\n#EXT-X-MEDIA-SEQUENCE:{}\n\
         #EXT-X-MAP:URI=\"{kind}-init.mp4\"\n",
        listed.start
    );
    for number in listed.clone() {
        out.push_str(&format!("#EXTINF:{CHUNK_S}.0,\n{kind}-{number}.m4s\n"));
    }
    out
}

fn mpd(listed: &Range<i64>, now_us: i64) -> String {
    let at = |us: i64| jiff::Timestamp::from_microsecond(us).expect("a time");
    let start_us = UNIX_START_S * SECOND_US;
    let begin = at(start_us - (FIRST + LISTED) * CHUNK_S * SECOND_US);
    let published = at(start_us + now_us);
    let mut out = format!(
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" \
         profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" type=\"dynamic\" \
         minimumUpdatePeriod=\"PT1S\" suggestedPresentationDelay=\"PT4S\" \
         availabilityStartTime=\"{begin}\" publishTime=\"{published}\" minBufferTime=\"PT2S\">\
         <Period id=\"0\" start=\"PT0S\">"
    );
    for (mime, codecs) in [("video", "avc1.4d400d"), ("audio", "mp4a.40.2")] {
        let id = &mime[..1];
        out.push_str(&format!(
            "<AdaptationSet contentType=\"{mime}\" mimeType=\"{mime}/mp4\" \
             segmentAlignment=\"true\" startWithSAP=\"1\"><Representation id=\"{id}\" \
             codecs=\"{codecs}\" bandwidth=\"90000\"><SegmentTemplate startNumber=\"{}\" \
             timescale=\"1\" initialization=\"{id}-init.mp4\" media=\"{id}-$Number$.m4s\">\
             <SegmentTimeline><S t=\"{}\" d=\"{CHUNK_S}\" r=\"{}\"/></SegmentTimeline>\
             </SegmentTemplate></Representation></AdaptationSet>",
            listed.start,
            listed.start * CHUNK_S,
            listed.end - listed.start - 1
        ));
    }
    out.push_str("</Period></MPD>");
    out
}

fn config(pull: Pull, url: &str) -> broadcast_client::Config {
    match pull {
        Pull::Hls => {
            super::hls_pull::session_config(&super::hls_pull::HlsPullRoute::new("cam", url))
        }
        Pull::Dash => {
            super::dash_pull::session_config(&super::dash_pull::DashPullRoute::new("cam", url))
        }
        Pull::Smooth => super::smooth_pull::session_config(
            &super::smooth_pull::SmoothPullRoute::new("cam", url),
        ),
    }
}

/// What the route made of the pull: when each sample is shown, by the source and in the output.
struct Played {
    source: [Vec<f64>; 2],
    out: [Vec<f64>; 2],
    marks: usize,
    /// The number and the bytes of every segment.
    segments: Vec<(u64, Vec<u8>)>,
    route: Arc<RouteHandle>,
}

async fn play(pull: Pull, container: Container, lost: [Range<i64>; 2]) -> Played {
    let name = match pull {
        Pull::Hls => "live.m3u8",
        Pull::Dash => "live.mpd",
        Pull::Smooth => "Manifest",
    };
    let url = format!("http://origin.test/{name}");
    let mut session = Session::open(
        url::Url::parse(&url).expect("url"),
        config(pull, &url),
        Instant::ZERO,
    )
    .expect("session");
    session.set_wall_clock(
        jiff::Timestamp::from_second(UNIX_START_S).expect("a time"),
        Instant::ZERO,
    );
    let ingest = if pull == Pull::Dash {
        EventIngest::new().stitching()
    } else {
        EventIngest::new()
    };
    let trunk = crate::source::base_trunk_config()
        .with_timed_capacity(nz(RING))
        .with_segment_capacity(nz(256))
        .with_part_capacity(nz(1024));
    let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
    let mut driver = IngestDriver::new(
        ingest,
        crate::source::base_ingest_config(handshake).with_trunk(trunk),
    );
    let route = RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(Duration::from_secs(2))
            .with_part_target(Duration::from_millis(500))
            .with_window_segments(64),
    )
    .with_container(container)
    .with_ts_cut_policy(transmux::SegmentCutPolicy::AnyRap);
    let route = Arc::new(route);
    let mut progress = DriverProgress::new();
    let origin = Origin { pull, lost };
    let mut wakes = BTreeSet::new();
    let mut now_us = 0_i64;
    let end_us = (CHUNKS * CHUNK_S + 20) * SECOND_US;
    let mut segments: Option<SegmentCursor> = None;
    let mut samples = None;
    let mut source = [Vec::new(), Vec::new()];
    let mut bytes = Vec::new();
    let mut numbered = Vec::new();
    let mut marks = 0;
    loop {
        let ended = now_us >= end_us;
        let now = Instant::from_micros(u64::try_from(now_us).expect("positive"));
        loop {
            let mut any = false;
            while let Some(action) = session.poll(now) {
                any = true;
                match action {
                    Action::HttpRequest { conn, url, .. } => {
                        let answer = origin.serve(url.as_str(), now_us);
                        let status = match answer {
                            Some(_) => StatusCode::OK,
                            None => StatusCode::NOT_FOUND,
                        };
                        session.on_response(conn, status, &http::HeaderMap::new(), now);
                        if let Some(body) = answer {
                            session.on_data(conn, &body, now);
                        }
                        session.on_closed(conn, None, now);
                    }
                    Action::WakeAt(at) => {
                        wakes.insert(i64::try_from(at.as_nanos().div_ceil(1_000)).expect("fits"));
                    }
                    Action::Close { .. } => {}
                    other => panic!("not an action of this rig: {other:?}"),
                }
            }
            if ended {
                driver.finish();
            }
            while let Some(event) = session.next_event() {
                driver.feed(event, now);
            }
            advance_route(&mut driver, &route, &mut progress).await;
            if driver.programs().next().is_some() {
                let trunk = route.await_first_trunk().await;
                let specs = trunk.tracks();
                let samples = samples.get_or_insert_with(|| trunk.subscribe_from_backlog());
                while let Some(item) = samples.poll() {
                    if let media_plane::trunk::SampleCursorItem::Timed { track_id, sample } = item {
                        let spec = specs.iter().find(|s| s.track_id == track_id);
                        let spec = spec.expect("announced");
                        source[usize::from(!spec.config.is_video())].push(shown_s(&sample, spec));
                    }
                }
                let segments = segments.get_or_insert_with(|| trunk.subscribe_segments());
                while let Some(item) = segments.poll() {
                    let SegmentCursorItem::Segment(entry) = item else {
                        panic!("the ring is large enough");
                    };
                    marks += usize::from(entry.discontinuous);
                    bytes.extend_from_slice(&entry.bytes);
                    let number = u64::from(entry.sequence_number.value());
                    numbered.push((number, entry.bytes.to_vec()));
                }
            }
            if !any {
                break;
            }
        }
        if ended {
            break;
        }
        let next_chunk = (now_us / (CHUNK_S * SECOND_US) + 1) * CHUNK_S * SECOND_US;
        let wake = wakes.iter().copied().find(|at| *at > now_us);
        now_us = next_chunk.min(wake.unwrap_or(next_chunk));
    }
    let media = if container == Container::Fmp4 {
        let program = media_plane::ingress::ProgramId::new(0);
        let init = route.init_bytes(program).expect("an init segment");
        media_from_mp4(&[init.to_vec(), bytes].concat(), CollectMode::Seekable).expect("fMP4")
    } else {
        media_from_ts(&bytes).expect("TS")
    };
    let out = [true, false].map(|video| {
        let track = media
            .tracks
            .iter()
            .find(|t| t.spec.config.is_video() == video);
        let track = track.expect("the track");
        track
            .samples
            .iter()
            .map(|s| shown_s(s, &track.spec))
            .collect()
    });
    if pull == Pull::Dash {
        source = [true, false].map(|video| {
            let all = origin.media(video);
            let read = source[usize::from(!video)].len();
            all[all.len() - read..].to_vec()
        });
    }
    Played {
        source,
        out,
        marks,
        segments: numbered,
        route,
    }
}

/// Audio against video in the output at the end, less what it is in the source. The pulls start both
/// tracks together, and the segmenter may drop what comes before the first key frame.
fn drift(played: &Played) -> f64 {
    let [video, audio] = [0, 1].map(|index| {
        let source = played.source[index].last().expect("media");
        played.out[index].last().expect("media") - source
    });
    audio - video
}

#[tokio::test]
#[ignore = "a survey, not a check"]
async fn survey() {
    println!("pull container | chunks lost video, audio | audio against video | marks");
    for pull in [Pull::Hls, Pull::Dash, Pull::Smooth] {
        for container in [Container::Fmp4, Container::MpegTs] {
            for (video, audio) in LOSSES {
                let lost = [LOST..LOST + video, LOST..LOST + audio];
                let played = play(pull, container, lost).await;
                let n = |t: &[Vec<f64>; 2]| (t[0].len(), t[1].len());
                let after = drift(&played);
                println!(
                    "{pull:?} {container:?} | {video} {audio} | {after:+.3} | {} {:?} {:?}",
                    played.marks,
                    n(&played.source),
                    n(&played.out)
                );
            }
        }
    }
}

const LOSSES: [(i64, i64); 8] = [
    (0, 0),
    (1, 0),
    (5, 0),
    (15, 0),
    (0, 1),
    (0, 5),
    (0, 15),
    (5, 2),
];

/// No further apart than without a loss: the audio of the Smooth fixture's fragments lasts a little
/// longer than they are apart.
async fn assert_in_sync(pull: Pull) {
    for container in [Container::Fmp4, Container::MpegTs] {
        let whole = drift(&play(pull, container, [LOST..LOST, LOST..LOST]).await);
        for (video, audio) in [(5, 0), (0, 5), (5, 2), (2, 5)] {
            let lost = [LOST..LOST + video, LOST..LOST + audio];
            let after = drift(&play(pull, container, lost).await);
            assert!(
                after.abs() < whole.abs() + IN_SYNC_S,
                "{pull:?} {container:?}, {video} and {audio} chunks lost: {after:+.3} s, {whole:+.3} s without"
            );
        }
    }
}

#[tokio::test]
async fn an_hls_pull_keeps_audio_and_video_together() {
    assert_in_sync(Pull::Hls).await;
}

#[tokio::test]
async fn a_dash_pull_keeps_audio_and_video_together() {
    assert_in_sync(Pull::Dash).await;
}

#[tokio::test]
async fn a_smooth_pull_keeps_audio_and_video_together() {
    assert_in_sync(Pull::Smooth).await;
}

/// What a player would load of the route: a playlist without findings, and with `GAP_DUMP` set the
/// files for `mediastreamvalidator` and `ffprobe`.
#[tokio::test]
async fn a_playlist_over_a_gap_in_one_track_has_no_findings() {
    /// A picture that lasts through the gap is a part longer than the part target, as it is in a
    /// stream whose own durations say so.
    const LONG_PART: [&str; 2] = ["hls-part-duration-range", "hls-part-exceeds-target"];
    for container in [Container::Fmp4, Container::MpegTs] {
        for (video, audio) in [(0, 0), (2, 0), (5, 0), (0, 5)] {
            let lost = [LOST..LOST + video, LOST..LOST + audio];
            let played = play(Pull::Hls, container, lost).await;
            let hls: Arc<dyn crate::output::Output> =
                Arc::new(crate::output::hls::HlsOutput::default());
            let streams = [("cam".to_string(), (Arc::clone(&played.route), vec![hls]))];
            let app = crate::origin::router(Arc::new(crate::origin::AppState::new(
                streams.into_iter().collect(),
            )));
            let (status, text) = crate::testutil::get_bytes(&app, "/cam/media.m3u8").await;
            assert_eq!(status, StatusCode::OK);
            let text = String::from_utf8(text).expect("text");
            let mut report = media_doctor::Report::with_cap(100);
            media_doctor::check_hls_playlist(&text, &mut report, &test_harness::limits::hls());
            let findings: Vec<_> = report
                .findings()
                .iter()
                .filter(|f| !LONG_PART.contains(&f.rule_id.as_str()))
                .collect();
            assert!(findings.is_empty(), "{findings:?}\n{text}");
            let Ok(root) = std::env::var("GAP_DUMP") else {
                continue;
            };
            let dir = std::path::Path::new(&root).join(format!("{container:?}-{video}-{audio}"));
            std::fs::create_dir_all(&dir).expect("dir");
            for line in text.lines() {
                let quoted = line
                    .split_once("URI=\"")
                    .and_then(|(_, r)| r.split('"').next());
                let plain = (!line.starts_with('#') && !line.is_empty()).then_some(line);
                let Some(uri) = quoted.or(plain).filter(|_| !line.contains("PRELOAD-HINT")) else {
                    continue;
                };
                let (status, bytes) =
                    crate::testutil::get_bytes(&app, &format!("/cam/{uri}")).await;
                if status == StatusCode::OK {
                    std::fs::write(dir.join(uri), bytes).expect("write");
                }
            }
            std::fs::write(dir.join("media.m3u8"), text).expect("write");
        }
    }
}

fn seconds(at: Option<Duration>) -> f64 {
    at.unwrap_or_default().as_secs_f64()
}

/// The MPD gives every segment the time its media has, and its last segment is the last there is.
#[tokio::test]
async fn an_mpd_has_the_numbers_and_times_of_the_segments_over_a_gap() {
    use broadcast_core::ParseWith;
    use dash_runtime::server::DashFlavour;
    let program = media_plane::ingress::ProgramId::new(0);
    for (video, audio) in [(0, 0), (1, 0), (2, 0), (5, 0), (0, 5), (5, 2)] {
        let lost = [LOST..LOST + video, LOST..LOST + audio];
        let played = play(Pull::Hls, Container::Fmp4, lost).await;
        let init = played.route.init_bytes(program).expect("init");
        let starts: std::collections::BTreeMap<u64, f64> = played
            .segments
            .iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .map(|(number, bytes)| {
                let media = [init.to_vec(), bytes.clone()].concat();
                let media = media_from_mp4(&media, CollectMode::Seekable).expect("fMP4");
                let video = media.tracks.iter().find(|t| t.spec.config.is_video());
                let video = video.filter(|t| !t.samples.is_empty());
                let track = video.or_else(|| media.tracks.iter().find(|t| !t.samples.is_empty()));
                let track = track.expect("media");
                let scale = f64::from(track.spec.timescale.get());
                (*number, dts(&track.samples[0]) as f64 / scale)
            })
            .collect();
        let (last, _) = starts.last_key_value().expect("segments");
        for flavour in [DashFlavour::Standard, DashFlavour::LowLatency] {
            let origin = jiff::Timestamp::from_second(UNIX_START_S).expect("a time");
            let render = match flavour {
                DashFlavour::Standard => crate::output::dash::render_mpd_at,
                _ => crate::output::dash::render_ll_dash_mpd_at,
            };
            let xml = render(&played.route, origin).expect("an MPD");
            let mpd =
                broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash());
            let mpd = mpd.expect("the MPD parses");
            let without_media = played.segments.iter().filter(|(_, bytes)| bytes.is_empty());
            let without_media: Vec<u64> = without_media.map(|(number, _)| *number).collect();
            let mut end_s = 0.0;
            let mut counted = 0;
            for period in &mpd.periods {
                let start_s = seconds(period.start);
                let template = period.adaptation_sets[0].representations[0]
                    .segment
                    .template
                    .as_ref();
                let multi = &template.expect("a template").multi;
                let scale = f64::from(multi.base.effective_timescale().get());
                let lasts_s = multi.duration.expect("a duration") as f64 / scale;
                let offset_s = multi.base.presentation_time_offset.unwrap_or(0) as f64 / scale;
                let first = multi.start_number.unwrap_or(1);
                let before = without_media.iter().filter(|n| **n < first).count();
                let hole_s = (before - counted) as f64 * lasts_s;
                counted = before;
                assert!(
                    (start_s - end_s - hole_s).abs() < 0.001,
                    "a hole between Periods other than {hole_s} s of segments without media:\n{xml}"
                );
                let until = match period.duration {
                    Some(lasts) => start_s + lasts.as_secs_f64(),
                    None => f64::INFINITY,
                };
                for (number, media_s) in starts.range(first..) {
                    let shown_s = start_s + media_s - offset_s;
                    if shown_s >= until - 0.001 {
                        break;
                    }
                    let stated_s = start_s + (number - first) as f64 * lasts_s;
                    assert!(
                        (shown_s - stated_s).abs() < 0.05,
                        "{number}: {shown_s} {stated_s}\n{xml}"
                    );
                    end_s = if number == last {
                        stated_s + lasts_s
                    } else {
                        until
                    };
                }
            }
            let shown_s = starts[last] + CHUNK_S as f64;
            assert!(
                (end_s - shown_s).abs() < 0.05,
                "the live edge: {end_s} {shown_s}\n{xml}"
            );
        }
    }
}
