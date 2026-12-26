//! #5224: an Interface-1 encoder that stops and starts again with other
//! settings plays on. Real HTTP requests on loopback, the tracks of committed
//! fixtures, both ways a source sends (one request per segment; one open
//! chunked `POST` per track), watched on the served playlists, MPD and
//! catch-up playlist.

use std::time::Duration;

use bytes::Bytes;
use reqwest::StatusCode;
use transmux::FragmentTrackData;
use transmux::pipeline::{Sample, TrackSpec, build_init_segment, build_media_segment};

use crate::config::{Config, InputSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::support::listener::bind_tcp;

const AV: &str = "ts/h264-aac.ts";
const OTHER_SIZE: &str = "ts/h264/interlaced.ts";
const HEVC: &str = "ts/hevc/main.ts";
const VIDEO: &str = "video";
const AUDIO: &str = "audio";
const TEXT: &str = "text";
const USER: &str = "encoder";
const PASSWORD: &str = "secret";
const CEILING: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);
/// More than the silence that tells a gone source.
const LONG_STOP: Duration = Duration::from_secs(15);
/// The old source is not known to be gone for a while yet.
const QUICK_STOP: Duration = Duration::from_millis(100);
const PACE: Duration = Duration::from_millis(400);
const RETRY: Duration = Duration::from_millis(500);
const SEGMENTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    RequestPerSegment,
    OpenPostPerTrack,
    /// The audio track's `POST` is open and delivering before the video header
    /// goes up, and until the video has been sent.
    AudioFirst,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct EncoderTrack {
    id: &'static str,
    spec: TrackSpec,
    movie_timescale: broadcast_core::timescale::Timescale,
    samples: Vec<Sample>,
    next: usize,
    time: u64,
    number: u32,
    /// How much the sequence number goes up by: one counter for all tracks.
    step: u32,
}

fn duration(sample: &Sample) -> u64 {
    u64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0))
}

impl EncoderTrack {
    fn header(&self) -> Vec<u8> {
        build_init_segment(std::slice::from_ref(&self.spec), self.movie_timescale).expect("init")
    }

    /// The samples up to one second of media, looping over the fixture and
    /// ending where a sync sample follows.
    fn segment(&mut self) -> Vec<u8> {
        let target = u64::from(self.spec.timescale.get());
        let mut taken = Vec::new();
        let mut length = 0;
        loop {
            let sample = &self.samples[self.next % self.samples.len()];
            if sample.flags.is_sync && length * 2 >= target {
                break;
            }
            length += duration(sample);
            taken.push(sample.clone());
            self.next += 1;
        }
        self.number += 1;
        let data = FragmentTrackData::new(self.spec.track_id, self.time, &taken);
        self.time += length;
        build_media_segment(self.number * self.step, &[data]).expect("segment")
    }

    /// One segment as chunks of one frame, each with its length in ticks.
    fn frames(&mut self) -> Vec<(u64, Vec<u8>)> {
        let target = u64::from(self.spec.timescale.get());
        let mut frames = Vec::new();
        let mut length = 0;
        self.number += 1;
        loop {
            let sample = &self.samples[self.next % self.samples.len()];
            if sample.flags.is_sync && length * 2 >= target {
                return frames;
            }
            let ticks = duration(sample);
            let one = std::slice::from_ref(sample);
            let data = FragmentTrackData::new(self.spec.track_id, self.time, one);
            let chunk = build_media_segment(self.number * self.step, &[data]).expect("chunk");
            frames.push((ticks, chunk));
            self.next += 1;
            self.time += ticks;
            length += ticks;
        }
    }

    fn header_path(&self) -> String {
        format!("/{}/init.mp4", self.id)
    }

    fn segment_path(&self) -> String {
        format!("/{}/{}.m4s", self.id, self.number)
    }
}

/// An encoder with its tracks, its media time starting at `start` seconds.
struct Encoder {
    tracks: Vec<EncoderTrack>,
}

impl Encoder {
    fn new(video: &str, audio: bool, start: u32) -> Encoder {
        let mut tracks = vec![Self::track(VIDEO, video, start)];
        if audio {
            tracks.push(Self::track(AUDIO, AV, start));
        }
        Encoder { tracks }
    }

    fn track(id: &'static str, fixture: &str, start: u32) -> EncoderTrack {
        let file = test_fixtures::read(fixture);
        let media = if fixture.ends_with(".ts") {
            test_harness::collect::media_from_ts(&file[..]).expect("demux")
        } else {
            let mode = test_harness::collect::CollectMode::Seekable;
            test_harness::collect::media_from_mp4(&file[..], mode).expect("demux")
        };
        let movie_timescale = media.movie_timescale;
        let track = media
            .tracks
            .into_iter()
            .find(|t| {
                t.spec.config.is_video() == (id == VIDEO)
                    && t.spec.config.is_audio() == (id == AUDIO)
            })
            .expect("the fixture has the track");
        EncoderTrack {
            id,
            time: u64::from(track.spec.timescale.get()) * u64::from(start),
            spec: track.spec,
            movie_timescale,
            samples: track.samples,
            next: 0,
            number: start,
            step: 1,
        }
    }

    fn mpd(&self) -> String {
        let sets: String = self
            .tracks
            .iter()
            .map(|t| {
                format!(
                    "<AdaptationSet contentType=\"{0}\" mimeType=\"{0}/mp4\"><SegmentTemplate \
                     timescale=\"1\" duration=\"1\" initialization=\"$RepresentationID$/init.mp4\" \
                     media=\"$RepresentationID$/$Number$.m4s\"/><Representation id=\"{0}\" \
                     bandwidth=\"1\"/></AdaptationSet>",
                    t.id
                )
            })
            .collect();
        format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" \
             availabilityStartTime=\"1970-01-01T00:00:00Z\" minBufferTime=\"PT1S\" \
             profiles=\"urn:mpeg:dash:profile:isoff-live:2011\"><Period id=\"1\" \
             start=\"PT0S\">{sets}</Period></MPD>"
        )
    }
}

struct Rig {
    ingest: String,
    origin: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<crate::Result<()>>,
    _archive: test_fixtures::process::Scratch,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Rig {
    async fn start(name: &str) -> Rig {
        let archive = test_fixtures::process::scratch_dir(name);
        let (bind, media) = bind_tcp();
        let (ingest, ingest_listener) = bind_tcp();
        let mut config = Config::default()
            .with_bind(bind.to_string())
            .with_target_duration(Duration::from_millis(500))
            .with_part_target(Duration::from_millis(100))
            .with_window_segments(32)
            .with_hold_cold_playlist(false)
            .with_routes(vec![Route {
                damage_policy: Default::default(),
                name: "cam".to_string(),
                input: InputSpec::DashifIngest {
                    listen: ingest.to_string(),
                    publishing_point: "/".to_string(),
                    auth: Some(crate::config::OutputAuthSpec::Basic {
                        username: USER.into(),
                        password: PASSWORD.into(),
                    }),
                    max_object_bytes: None,
                    body_timeout_secs: None,
                },
                outputs: vec![OutputKind::LlHls, OutputKind::Dash, OutputKind::Catchup],
                dvr: DvrConfig::default()
                    .with_enabled(true)
                    .with_retention_periods(100)
                    .with_archive_root(archive.path().to_string_lossy().to_string()),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }]);
        config
            .prebound
            .with_tcp(ingest.to_string(), ingest_listener);
        config.validate().expect("a valid configuration");
        let server = tokio::spawn(
            crate::Server::new(
                crate::ServeRequest::new(config)
                    .with_registry(crate::registry::SchemeRegistry::new())
                    .with_prebound_media(media),
            )
            .serve(),
        );
        let rig = Rig {
            ingest: format!("http://{ingest}"),
            origin: format!("http://{bind}/cam"),
            client: crate::support::http::client(),
            server,
            _archive: archive,
        };
        rig.wait_until_listening().await;
        rig
    }

    async fn wait_until_listening(&self) {
        let deadline = tokio::time::Instant::now() + CEILING;
        while self.client.post(&self.ingest).send().await.is_err() {
            assert!(!self.server.is_finished(), "the server ended");
            assert!(tokio::time::Instant::now() < deadline, "never listened");
            tokio::time::sleep(POLL).await;
        }
    }

    async fn post(&self, path: &str, body: impl Into<reqwest::Body>) -> StatusCode {
        self.client
            .post(format!("{}{path}", self.ingest))
            .basic_auth(USER, Some(PASSWORD))
            .body(body)
            .send()
            .await
            .unwrap_or_else(|e| panic!("POST {path}: {e}"))
            .status()
    }

    async fn post_mpd(&self, encoder: &Encoder) {
        assert_eq!(self.post("/live.mpd", encoder.mpd()).await, 200);
    }

    async fn post_header(&self, track: &EncoderTrack) -> StatusCode {
        self.post(&track.header_path(), track.header()).await
    }

    async fn post_segment(&self, track: &mut EncoderTrack) -> StatusCode {
        let body = track.segment();
        self.post(&track.segment_path(), body).await
    }

    /// Post `track`'s header until it is taken, as §5.3 item 2 has a source do
    /// after a 400.
    async fn start_track(&self, track: &EncoderTrack) {
        let deadline = tokio::time::Instant::now() + CEILING;
        while self.post_header(track).await != 200 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the header of {} was never taken",
                track.id
            );
            tokio::time::sleep(RETRY).await;
        }
    }

    /// The encoder starts, sends `segments` of each track and dies.
    async fn run(&self, encoder: &mut Encoder, segments: usize, style: Style) {
        self.send(encoder, segments, Duration::ZERO, style).await;
    }

    /// The encoder starts and sends a segment of each track every `pace`. Every
    /// track runs by itself, as over a connection of its own (§6.2 item 7).
    async fn send(&self, encoder: &mut Encoder, segments: usize, pace: Duration, style: Style) {
        self.post_mpd(encoder).await;
        let audio_open = &tokio::sync::Semaphore::new(0);
        let alone = encoder.tracks.len() == 1;
        let tracks = encoder.tracks.iter_mut().map(|track| async move {
            if style == Style::AudioFirst && track.id == VIDEO && !alone {
                let _open = audio_open.acquire().await.unwrap();
            }
            self.start_track(track).await;
            if style == Style::RequestPerSegment {
                for _ in 0..segments {
                    assert_eq!(self.post_segment(track).await, 200, "{}", track.id);
                    tokio::time::sleep(pace).await;
                }
                return;
            }
            let (body, request) = self.open_post(track);
            let _dies = AbortOnDrop(request);
            for _ in 0..segments {
                body.send(track.segment().into()).unwrap();
                tokio::time::sleep(pace.max(Duration::from_millis(50))).await;
                if track.id == AUDIO {
                    audio_open.add_permits(1);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        futures_util::future::join_all(tracks).await;
    }

    fn open_post(
        &self,
        track: &EncoderTrack,
    ) -> (
        tokio::sync::mpsc::UnboundedSender<Bytes>,
        tokio::task::JoinHandle<()>,
    ) {
        let (body, chunks) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
        let stream = futures_util::stream::unfold(chunks, |mut chunks| async move {
            let chunk = chunks.recv().await?;
            Some((Ok::<_, std::io::Error>(chunk), chunks))
        });
        let request = self
            .client
            .post(format!("{}{}", self.ingest, track.segment_path()))
            .basic_auth(USER, Some(PASSWORD))
            .body(reqwest::Body::wrap_stream(stream));
        let request = tokio::spawn(async move {
            let _ = request.send().await;
        });
        (body, request)
    }

    async fn get(&self, path: &str) -> Option<String> {
        let response = self
            .client
            .get(format!("{}/{path}", self.origin))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.text().await.ok()
    }

    async fn wait_for(&self, path: &str, what: &str, ready: impl Fn(&str) -> bool) -> String {
        let deadline = tokio::time::Instant::now() + CEILING;
        let mut last = None;
        loop {
            if let Some(body) = self.get(path).await {
                if ready(&body) {
                    return body;
                }
                last = Some(body);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{path} never showed {what}: {last:?}"
            );
            tokio::time::sleep(POLL).await;
        }
    }

    async fn media(&self, path: &str) -> StatusCode {
        self.client
            .get(format!("{}/{path}", self.origin))
            .send()
            .await
            .expect("served")
            .status()
    }
}

fn segments(playlist: &str) -> Vec<String> {
    playlist
        .lines()
        .filter(|l| !l.starts_with('#') && l.ends_with(".m4s"))
        .map(str::to_string)
        .collect()
}

fn maps(playlist: &str) -> Vec<&str> {
    playlist
        .lines()
        .filter_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\"")?.split('"').next())
        .collect()
}

fn media_sequence(playlist: &str) -> usize {
    playlist
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:")?.parse().ok())
        .expect("a media sequence number")
}

fn listed_after_the_discontinuity(playlist: &str) -> usize {
    playlist
        .rsplit_once("#EXT-X-DISCONTINUITY\n")
        .map_or(0, |(_, tail)| segments(tail).len())
}

struct Change {
    name: &'static str,
    first: (&'static str, bool),
    second: (&'static str, bool),
    codecs: &'static [&'static str],
    absent: &'static [&'static str],
    resolution: &'static str,
}

const CHANGES: [Change; 4] = [
    Change {
        name: "size",
        first: (AV, true),
        second: (OTHER_SIZE, true),
        codecs: &["avc1.", "mp4a."],
        absent: &["hvc1."],
        resolution: "720x576",
    },
    Change {
        name: "codec",
        first: (AV, true),
        second: (HEVC, true),
        codecs: &["hvc1.", "mp4a."],
        absent: &["avc1."],
        resolution: "320x240",
    },
    Change {
        name: "audio-added",
        first: (AV, false),
        second: (AV, true),
        codecs: &["avc1.", "mp4a."],
        absent: &[],
        resolution: "320x240",
    },
    Change {
        name: "audio-removed",
        first: (AV, true),
        second: (AV, false),
        codecs: &["avc1."],
        absent: &["mp4a."],
        resolution: "320x240",
    },
];

async fn plays_after(change: &Change, style: Style, stop: Duration) {
    let name = format!("{} {style:?} after {stop:?}", change.name);
    let rig = Rig::start(change.name).await;
    let mut first = Encoder::new(change.first.0, change.first.1, 100);
    rig.run(&mut first, SEGMENTS, style).await;
    let before = rig
        .wait_for("media.m3u8", "the first session", |b| {
            segments(b).len() + 1 >= SEGMENTS
        })
        .await;
    tokio::time::sleep(stop).await;

    let mut second = Encoder::new(change.second.0, change.second.1, 200);
    let old_map = maps(&before)[0];
    let after = tokio::select! {
        () = rig.send(&mut second, usize::MAX, PACE, style) => panic!("never ends"),
        after = rig.wait_for("media.m3u8", &name, |b| {
            !b.contains(old_map) && listed_after_the_discontinuity(b) >= 3
        }) => after,
    };
    assert_eq!(after.matches("#EXT-X-DISCONTINUITY\n").count(), 1, "{name}");
    let (old_maps, new_maps) = (maps(&before), maps(&after));
    assert_eq!((old_maps.len(), new_maps.len()), (1, 1), "{name}: {after}");
    assert_ne!(old_maps, new_maps, "{name}: a new init segment");
    let old = segments(&before);
    assert!(
        media_sequence(&after) >= media_sequence(&before) + old.len(),
        "{name}: the numbers go on"
    );
    for path in old
        .iter()
        .chain(&segments(&after))
        .map(String::as_str)
        .chain(old_maps)
        .chain(new_maps)
    {
        assert_eq!(rig.media(path).await, 200, "{name}: {path}");
    }

    let master = rig.get("master.m3u8").await.expect("master");
    assert!(
        master.contains(&format!("RESOLUTION={}", change.resolution)),
        "{name}: {master}"
    );
    let mpd = rig.get("manifest.mpd").await.expect("mpd");
    let period = mpd.rsplit("<Period").next().expect("a Period");
    for codec in change.codecs {
        assert!(master.contains(codec), "{name}: {codec} in {master}");
    }
    for codec in change.absent {
        assert!(!master.contains(codec), "{name}: {codec} in {master}");
    }
    let (width, _) = change.resolution.split_once('x').expect("a size");
    assert!(
        period.contains(change.codecs[0]) && period.contains(&format!("width=\"{width}\"")),
        "{name}: {period}"
    );

    let recorded = rig
        .wait_for("catchup.m3u8", "both sessions", |b| {
            listed_after_the_discontinuity(b) >= 2 && b.matches("#EXTINF").count() >= old.len() + 2
        })
        .await;
    assert!(maps(&recorded).len() >= 2, "{name}: {recorded}");
}

async fn every_change_plays(style: Style, stop: Duration) {
    futures_util::future::join_all(CHANGES.iter().map(|c| plays_after(c, style, stop))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_plays_after_a_stop_with_a_request_per_segment() {
    every_change_plays(Style::RequestPerSegment, LONG_STOP).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_plays_after_a_stop_with_an_open_post_per_track() {
    every_change_plays(Style::OpenPostPerTrack, LONG_STOP).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_plays_after_a_quick_restart_with_a_request_per_segment() {
    every_change_plays(Style::RequestPerSegment, QUICK_STOP).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_plays_after_a_quick_restart_with_an_open_post_per_track() {
    every_change_plays(Style::OpenPostPerTrack, QUICK_STOP).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_plays_when_the_audio_starts_first() {
    futures_util::future::join(
        every_change_plays(Style::AudioFirst, QUICK_STOP),
        every_change_plays(Style::AudioFirst, LONG_STOP),
    )
    .await;
}

/// The same encoder again: the session goes on, with no second init segment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unchanged_restart_goes_on() {
    for style in [Style::RequestPerSegment, Style::OpenPostPerTrack] {
        let rig = Rig::start("unchanged").await;
        rig.run(&mut Encoder::new(AV, true, 100), SEGMENTS, style)
            .await;
        rig.run(&mut Encoder::new(AV, true, 200), SEGMENTS, style)
            .await;
        let playlist = rig
            .wait_for("media.m3u8", "both runs", |b| {
                segments(b).len() >= 2 * SEGMENTS - 2
            })
            .await;
        assert_eq!(maps(&playlist).len(), 1, "{style:?}: {playlist}");
    }
}

/// A second source, a late retry of an old header and a repeated MPD, all
/// against a source that is running.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_resets_a_running_stream() {
    let rig = Rig::start("running").await;
    let other = Encoder::new(OTHER_SIZE, true, 500);
    let mut running = Encoder::new(AV, false, 100);
    rig.post_mpd(&running).await;
    assert_eq!(rig.post_header(&running.tracks[0]).await, 200);
    let repeated = running.mpd().replace("PT1S", "PT2S");
    // Until its first segment a session takes further tracks, whoever sends them.
    assert_eq!(rig.post_segment(&mut running.tracks[0]).await, 200);

    let stop = tokio::sync::Notify::new();
    let source = async {
        let mut sent = 1;
        loop {
            assert_eq!(rig.post_segment(&mut running.tracks[0]).await, 200);
            sent += 1;
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
                () = stop.notified(), if sent > SEGMENTS => return sent,
            }
        }
    };
    let intruder = async {
        for _ in 0..3 {
            rig.post_mpd(&other).await;
            let headers = futures_util::future::join_all(
                other.tracks.iter().map(|track| rig.post_header(track)),
            )
            .await;
            assert_eq!(headers, [400, 400], "refused as before");
            assert_eq!(rig.post("/live.mpd", repeated.clone()).await, 200);
        }
        stop.notify_one();
    };
    let (sent, ()) = tokio::join!(source, intruder);

    let playlist = rig
        .wait_for("media.m3u8", "every segment sent", |b| {
            segments(b).len() + 1 >= sent
        })
        .await;
    assert_eq!(maps(&playlist).len(), 1, "{playlist}");
    assert!(!playlist.contains("#EXT-X-DISCONTINUITY\n"), "{playlist}");
    let master = rig.get("master.m3u8").await.expect("master");
    assert!(master.contains("RESOLUTION=320x240"), "{master}");
    assert!(!master.contains("mp4a."), "{master}");
}

/// An upload of the running session is open: the changed header is refused at
/// once, and the upload goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_upload_refuses_the_change() {
    let rig = Rig::start("open-upload").await;
    let other = Encoder::new(OTHER_SIZE, true, 500);
    let mut running = Encoder::new(AV, true, 100);
    rig.post_mpd(&running).await;
    for track in &running.tracks {
        assert_eq!(rig.post_header(track).await, 200);
    }
    for track in &mut running.tracks {
        let (body, request) = rig.open_post(track);
        body.send(track.segment().into()).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let asked = tokio::time::Instant::now();
        assert_eq!(rig.post_header(&other.tracks[0]).await, 400);
        assert!(asked.elapsed() < Duration::from_secs(2), "refused at once");
        drop(body);
        request.await.unwrap();
    }
    for _ in 0..2 {
        for track in &mut running.tracks {
            assert_eq!(rig.post_segment(track).await, 200);
        }
    }
    let playlist = rig
        .wait_for("media.m3u8", "the running session", |b| {
            segments(b).len() >= 2
        })
        .await;
    assert_eq!(maps(&playlist).len(), 1, "{playlist}");
}

async fn still_the_first_session(rig: &Rig, sent: usize, what: &str) {
    let playlist = rig
        .wait_for("media.m3u8", what, |b| segments(b).len() + 2 >= sent)
        .await;
    assert_eq!(maps(&playlist).len(), 1, "{what}: {playlist}");
    let master = rig.get("master.m3u8").await.expect("master");
    assert!(master.contains("RESOLUTION=320x240"), "{what}: {master}");
    assert!(!master.contains("hvc1"), "{what}: {master}");
}

async fn started(name: &str, encoder: &Encoder) -> Rig {
    let rig = Rig::start(name).await;
    rig.post_mpd(encoder).await;
    for track in &encoder.tracks {
        assert_eq!(rig.post_header(track).await, 200);
    }
    rig
}

/// Every segment in chunks of one frame, sent in real time.
async fn send_frames(rig: &Rig, track: &mut EncoderTrack) {
    let timescale = u64::from(track.spec.timescale.get());
    let start = tokio::time::Instant::now();
    let mut sent = 0;
    let frames = track.frames();
    let (body, request) = rig.open_post(track);
    for (length, chunk) in frames {
        body.send(chunk.into()).unwrap();
        sent += length;
        tokio::time::sleep_until(start + Duration::from_millis(sent * 1000 / timescale)).await;
    }
    drop(body);
    request.await.unwrap();
}

/// What a running encoder does half way.
#[derive(Clone, Copy, Debug)]
enum Quirk {
    Nothing,
    /// Media time and sequence number start again, without a new header.
    Loops,
    /// Every segment comes a second time, one segment late, from a redundant
    /// source.
    IsTwo,
}

/// A standby encoder with other settings that tries its MPD and header all the
/// time, against one that stalls, for longer than its silence is waited for,
/// too, or whose timeline is not a plain one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_standby_does_not_take_over_a_running_stream() {
    let cases = [
        (true, 1, 0, Quirk::Nothing),
        (true, 1, 500, Quirk::Nothing),
        (true, 2, 12_000, Quirk::Nothing),
        (false, 1, 3500, Quirk::Nothing),
        (false, 2, 12_000, Quirk::Nothing),
        (false, 1, 0, Quirk::Loops),
        (true, 1, 500, Quirk::Loops),
        (false, 1, 0, Quirk::IsTwo),
        (false, 1, 12_000, Quirk::IsTwo),
    ];
    let runs = cases.map(|(frames, step, stall, quirk)| async move {
        let what = format!("frames {frames}, step {step}, stall {stall} ms, {quirk:?}");
        let mut running = Encoder::new(AV, false, 100);
        running.tracks[0].step = step;
        let rig = started("standby", &running).await;
        let standby = Encoder::new(HEVC, true, 500);
        let retries = async {
            loop {
                rig.post_mpd(&standby).await;
                rig.post_header(&standby.tracks[0]).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let track = &mut running.tracks[0];
        let source = async {
            let mut last: Option<(String, Vec<u8>)> = None;
            for n in 0..10 {
                if n == 5 {
                    tokio::time::sleep(Duration::from_millis(stall)).await;
                    if matches!(quirk, Quirk::Loops) {
                        (track.time, track.number) = (0, 0);
                    }
                }
                if frames {
                    send_frames(&rig, track).await;
                    continue;
                }
                let late = matches!(quirk, Quirk::IsTwo).then(|| last.take()).flatten();
                if let Some((path, body)) = late {
                    assert_eq!(rig.post(&path, body).await, 200, "{what}");
                }
                let body = track.segment();
                last = Some((track.segment_path(), body.clone()));
                assert_eq!(rig.post(&track.segment_path(), body).await, 200, "{what}");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        };
        tokio::select! {
            () = retries => {}
            () = source => {}
        }
        still_the_first_session(&rig, 9, &what).await;
    });
    futures_util::future::join_all(runs).await;
}

/// Stray objects against a running stream, then the same encoder again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stray_manifests_and_headers_change_nothing() {
    let own = Encoder::new(AV, false, 100).mpd();
    let strays = [
        own.replace(
            "$RepresentationID$/init.mp4",
            "$RepresentationID$/$Number$.m4s",
        ),
        own.replace("$RepresentationID$/init.mp4", "$RepresentationID$/106.m4s"),
        own.replace(
            "$RepresentationID$/init.mp4",
            "$RepresentationID$/first.mp4",
        ),
        own.replace("Period id=\"1\"", "Period id=\"2\""),
        own.replace("</Period>", "</Period><Period id=\"2\" start=\"PT9S\"/>"),
        own.replace("\"video\"", "\"other\""),
    ];
    let runs = strays.map(|stray| async move {
        let mut encoder = Encoder::new(AV, false, 100);
        let rig = started("stray", &encoder).await;
        for n in 0..6 {
            assert_eq!(
                rig.post_segment(&mut encoder.tracks[0]).await,
                200,
                "{stray}"
            );
            if n == 2 {
                assert_eq!(rig.post("/live.mpd", stray.clone()).await, 200);
            }
        }
        assert_eq!(rig.post("/live.mpd", stray.clone()).await, 200);
        for wait in [1, 12] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let mut again = Encoder::new(AV, false, 200 + u32::try_from(wait).unwrap() * 10);
            rig.post_mpd(&again).await;
            assert_eq!(rig.post_header(&again.tracks[0]).await, 200, "{stray}");
            for _ in 0..3 {
                assert_eq!(rig.post_segment(&mut again.tracks[0]).await, 200, "{stray}");
            }
        }
        still_the_first_session(&rig, 12, &stray).await;
    });
    futures_util::future::join_all(runs).await;
}

/// The header before every segment, with the time it was made in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_time_stamp_in_the_header_is_not_a_change() {
    let mut encoder = Encoder::new(AV, false, 100);
    let rig = started("stamped", &encoder).await;
    let track = &mut encoder.tracks[0];
    for n in 0..8u8 {
        let mut header = track.header();
        let mvhd = header.windows(4).position(|w| w == b"mvhd").expect("mvhd");
        header[mvhd + 15] = n;
        assert_eq!(rig.post(&track.header_path(), header).await, 200);
        assert_eq!(rig.post_segment(track).await, 200);
    }
    still_the_first_session(&rig, 8, "stamped").await;
}

/// An encoder that sends without waiting for any answer: after a quick restart
/// its header is refused, as it cannot be told from a second source's; after a
/// longer stop it plays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_encoder_that_does_not_wait_for_answers() {
    let runs = [(QUICK_STOP, 400), (LONG_STOP, 200)].map(|(stop, expected)| async move {
        let mut first = Encoder::new(AV, false, 100);
        let rig = started("no-wait", &first).await;
        for _ in 0..SEGMENTS {
            assert_eq!(rig.post_segment(&mut first.tracks[0]).await, 200);
        }
        tokio::time::sleep(stop).await;
        let mut second = Encoder::new(HEVC, false, 0);
        let track = &mut second.tracks[0];
        let (path, body) = (track.header_path(), track.header());
        let (header, ()) = tokio::join!(rig.post(&path, body), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            for _ in 0..SEGMENTS {
                assert_eq!(rig.post_segment(track).await, 200);
            }
        });
        assert_eq!(header, expected, "after {stop:?}");
        if expected == 200 {
            rig.wait_for("master.m3u8", "the second encoder", |b| b.contains("hvc1"))
                .await;
        }
    });
    futures_util::future::join_all(runs).await;
}

/// A text track with one segment in all, against a standby with another text
/// header; then a restart with another picture size.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sparse_text_track() {
    let with_text = |video: &str, start| {
        let mut encoder = Encoder::new(video, false, start);
        let subtitle = "mp4/cmaf-av-subtitle/av-subtitle-frag.mp4";
        encoder.tracks.push(Encoder::track(TEXT, subtitle, start));
        encoder
    };
    let mut running = with_text(AV, 100);
    let rig = started("text", &running).await;
    let rival = Encoder::track(AUDIO, AV, 0).header();
    assert_eq!(rig.post_segment(&mut running.tracks[1]).await, 200);
    let standby = async {
        loop {
            let status = rig.post("/text/init.mp4", rival.clone()).await;
            assert_eq!(status, 400);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let source = async {
        for _ in 0..26 {
            assert_eq!(rig.post_segment(&mut running.tracks[0]).await, 200);
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    tokio::select! {
        () = standby => {}
        () = source => {}
    }
    still_the_first_session(&rig, 26, "text").await;

    let mut second = with_text(OTHER_SIZE, 200);
    rig.run(&mut second, SEGMENTS, Style::RequestPerSegment)
        .await;
    rig.wait_for("master.m3u8", "the second encoder", |b| {
        b.contains("RESOLUTION=720x576")
    })
    .await;
}
