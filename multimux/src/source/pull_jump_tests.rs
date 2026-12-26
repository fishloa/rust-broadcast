//! What a route serves when the timeline of a pulled source jumps (issue #5239).
//!
//! A real [`Session`] of each pull plays a live origin held in memory, on a virtual clock, through
//! the production ingest into the route, and the playlists are read back over the real router.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use broadcast_client::{Action, Config, ConnId, Event, Session, SourceKind};
use broadcast_common::clock33;
use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use media_plane::ingress::{HandshakePolicy, IngestDriver};
use test_harness::collect::{Collected, cmaf_from_media, media_from_ts};
use test_harness::smooth_live;
use test_harness::values::nz;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{Container, Sample};

use crate::output::Output;
use crate::output::catchup::CatchupOutput;
use crate::output::dash::DashOutput;
use crate::output::hls::HlsOutput;
use crate::output::ll_dash::LlDashOutput;
use crate::output::smooth::SmoothOutput;
use crate::route::{RouteConfig, RouteHandle};
use crate::source::client_host::EventIngest;
use crate::source::{DriverProgress, advance_route};

const SECOND_US: u64 = 1_000_000;
/// Where the source's timeline starts, so that an hour can be taken from it.
const BASE_S: i64 = 7_200;
const LISTED: usize = 6;
const BEFORE: usize = 8;
const AFTER: usize = 8;
const WINDOW: usize = 32;
const RING: usize = 1 << 14;
const UNIX_START_S: i64 = 1_800_000_000;

/// One closed group of pictures and the audio beside it, on the source's own timeline.
struct Chunk {
    media: Collected,
    duration_us: i64,
}

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn to_us(ticks: i64, timescale: u32) -> i64 {
    i64::try_from(i128::from(ticks) * i128::from(SECOND_US) / i128::from(timescale)).expect("fits")
}

fn to_ticks(us: i64, timescale: u32) -> i64 {
    i64::try_from(i128::from(us) * i128::from(timescale) / i128::from(SECOND_US)).expect("fits")
}

/// The committed capture in chunks of about two seconds, each from a key frame to the next but one.
fn chunks() -> Vec<Chunk> {
    let media = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let video = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video");
    let scale = video.spec.timescale.get();
    let edges: Vec<i64> = video
        .samples
        .iter()
        .filter(|s| s.flags.is_sync)
        .step_by(2)
        .map(|s| to_us(dts(s), scale))
        .collect();
    edges
        .windows(2)
        .map(|edge| {
            let mut part = media.clone();
            for track in &mut part.tracks {
                let scale = track.spec.timescale.get();
                track
                    .samples
                    .retain(|s| (edge[0]..edge[1]).contains(&to_us(dts(s), scale)));
            }
            Chunk {
                media: part,
                duration_us: edge[1] - edge[0],
            }
        })
        .collect()
}

impl Chunk {
    fn shifted(&self, us: i64) -> Collected {
        let mut media = self.media.clone();
        for track in &mut media.tracks {
            let ticks = to_ticks(us, track.spec.timescale.get());
            for sample in &mut track.samples {
                if let Some(t) = sample.timing.as_mut() {
                    t.shift(ticks);
                }
            }
        }
        media
    }
}

fn ts_of(media: &Collected) -> Vec<u8> {
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        Duration::from_secs(10),
    );
    let mut samples: Vec<(i64, TrackId, Sample)> = Vec::new();
    for track in &media.tracks {
        let spec = Box::new(track.spec.clone());
        stage
            .feed(MuxInput::Track(spec), Instant::ZERO)
            .expect("track");
        let scale = track.spec.timescale.get();
        samples.extend(
            track
                .samples
                .iter()
                .map(|s| (to_us(dts(s), scale), track.spec.track_id, s.clone())),
        );
    }
    samples.sort_by_key(|(at, ..)| *at);
    for (_, track, sample) in samples {
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("sample");
    }
    stage.finish().expect("finish");
    let mut out = Vec::new();
    while let Some(output) = stage.poll() {
        if let MuxOutput::Bytes(bytes) = output {
            out.extend_from_slice(&bytes);
        }
    }
    let first = samples_start_us(media);
    at_source_time(out, first)
}

fn samples_start_us(media: &Collected) -> i64 {
    media
        .tracks
        .iter()
        .map(|t| to_us(dts(&t.samples[0]), t.spec.timescale.get()))
        .min()
        .expect("a track")
}

const TS_PACKET: usize = 188;

/// The muxer starts its clock at its first sample; this puts the source's own time back.
fn at_source_time(mut ts: Vec<u8>, first_us: i64) -> Vec<u8> {
    let by = to_ticks(first_us, 90_000);
    let moved = |t: u64| clock33::add_signed(t, by);
    for packet in ts.chunks_exact_mut(TS_PACKET) {
        let has_adaptation = packet[3] & 0x20 != 0;
        let payload = if has_adaptation {
            5 + usize::from(packet[4])
        } else {
            4
        };
        if has_adaptation && packet[4] > 0 && packet[5] & 0x10 != 0 {
            let raw = u64::from(u32::from_be_bytes([
                packet[6], packet[7], packet[8], packet[9],
            ]));
            let base = moved(raw << 1 | u64::from(packet[10] >> 7));
            packet[6..10].copy_from_slice(&u32::try_from(base >> 1).expect("fits").to_be_bytes());
            packet[10] = packet[10] & 0x7F | u8::try_from(base & 1).expect("fits") << 7;
        }
        let pes = &mut packet[payload.min(TS_PACKET)..];
        if pes.len() < 19 || pes[..3] != [0, 0, 1] || pes[3] < 0xC0 {
            continue;
        }
        let flags = pes[7];
        for (present, at) in [(flags & 0x80 != 0, 9), (flags & 0x40 != 0, 14)] {
            if present {
                let field: [u8; 5] = pes[at..at + 5].try_into().expect("five bytes");
                let time = moved(clock33::unpack_marked(&field).timestamp);
                pes[at..at + 5].copy_from_slice(&clock33::pack_marked(time, field[0] >> 4));
            }
        }
    }
    ts
}

const TFDT_TIME: usize = 8;

/// The init and the one media segment of the track of `media` that is video or not, its `tfdt` set
/// to the first sample's own time.
fn cmaf_of(media: &Collected, video: bool) -> (Vec<u8>, Vec<u8>) {
    let mut media = media.clone();
    media.tracks.retain(|t| t.spec.config.is_video() == video);
    let start = dts(&media.tracks[0].samples[0]);
    let out = cmaf_from_media(&media, Duration::from_secs(3_600)).expect("cmaf");
    let [segment] = &out.media_segments[..] else {
        panic!("one segment per chunk");
    };
    let mut segment = segment.clone();
    let at = segment.windows(4).position(|w| w == b"tfdt").expect("tfdt") + TFDT_TIME;
    segment[at..at + size_of::<i64>()].copy_from_slice(&start.to_be_bytes());
    (out.init_segment, segment)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pull {
    HlsTs,
    HlsMarked,
    Dash,
    Smooth,
    TsHttp,
    Events,
}

/// What the source does between its ninth and tenth chunk.
#[derive(Clone, Copy, Debug)]
struct Turn {
    name: &'static str,
    /// How far the timeline moves from where it would have gone on.
    jump_s: i64,
    /// How long the source gives nothing.
    silence_s: u64,
}

struct Origin {
    pull: Pull,
    chunks: Vec<Chunk>,
    turn: Turn,
}

impl Origin {
    fn offset_us(&self, index: usize) -> i64 {
        let jump = if index < BEFORE { 0 } else { self.turn.jump_s };
        (BASE_S + jump) * SECOND_US as i64
    }

    /// The virtual time chunk `index` is complete at the origin.
    fn ready_us(&self, index: usize) -> u64 {
        let played: i64 = self.chunks[LISTED..=index]
            .iter()
            .map(|c| c.duration_us)
            .sum();
        let silence = if index < BEFORE {
            0
        } else {
            self.turn.silence_s
        };
        u64::try_from(played).expect("positive") + silence * SECOND_US
    }

    fn count(&self, now_us: u64) -> usize {
        (LISTED..BEFORE + AFTER)
            .take_while(|i| self.ready_us(*i) <= now_us)
            .last()
            .map_or(LISTED, |i| i + 1)
    }

    fn listed(&self, now_us: u64) -> Range<usize> {
        let end = self.count(now_us);
        end - LISTED..end
    }

    fn serve(&self, path: &str, now_us: u64) -> Option<Vec<u8>> {
        match self.pull {
            Pull::HlsTs | Pull::HlsMarked => self.hls(path, now_us),
            Pull::Dash => self.dash(path, now_us),
            Pull::Smooth => self.smooth(path, now_us),
            Pull::TsHttp | Pull::Events => None,
        }
    }

    fn hls(&self, path: &str, now_us: u64) -> Option<Vec<u8>> {
        if path.ends_with(".m3u8") {
            let listed = self.listed(now_us);
            let mut out = format!(
                "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:{}\n",
                listed.start
            );
            for index in listed {
                if index == BEFORE && self.pull == Pull::HlsMarked {
                    out.push_str("#EXT-X-DISCONTINUITY\n");
                }
                let secs = self.chunks[index].duration_us as f64 / SECOND_US as f64;
                out.push_str(&format!("#EXTINF:{secs:.6},\n{index}.ts\n"));
            }
            return Some(out.into_bytes());
        }
        let index: usize = path.rsplit('/').next()?.strip_suffix(".ts")?.parse().ok()?;
        Some(ts_of(&self.chunks[index].shifted(self.offset_us(index))))
    }

    fn dash(&self, path: &str, now_us: u64) -> Option<Vec<u8>> {
        let name = path.rsplit('/').next()?;
        if name.ends_with(".mpd") {
            return Some(self.mpd(now_us).into_bytes());
        }
        let (kind, rest) = name.split_once('-')?;
        let video = kind == "v";
        if rest == "init.mp4" {
            return Some(cmaf_of(&self.chunks[0].media, video).0);
        }
        let time: i64 = rest.strip_suffix(".m4s")?.parse().ok()?;
        self.listed(now_us).find_map(|index| {
            let media = self.chunks[index].shifted(self.offset_us(index));
            let track = media
                .tracks
                .iter()
                .find(|t| t.spec.config.is_video() == video)?;
            (dts(&track.samples[0]) == time).then(|| cmaf_of(&media, video).1)
        })
    }

    fn mpd(&self, now_us: u64) -> String {
        let published = jiff::Timestamp::from_microsecond(
            UNIX_START_S * SECOND_US as i64 + i64::try_from(now_us).expect("fits"),
        )
        .expect("a time");
        let listed_first: i64 = self.chunks[..LISTED].iter().map(|c| c.duration_us).sum();
        let begin =
            jiff::Timestamp::from_microsecond(UNIX_START_S * SECOND_US as i64 - listed_first)
                .expect("a time");
        let listed = self.listed(now_us);
        let mut out = format!(
            "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" \
             profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" type=\"dynamic\" \
             minimumUpdatePeriod=\"PT1S\" suggestedPresentationDelay=\"PT4S\" \
             availabilityStartTime=\"{begin}\" publishTime=\"{published}\" \
             minBufferTime=\"PT2S\">"
        );
        let restarted = listed.end > BEFORE;
        let from = if restarted { BEFORE } else { listed.start };
        out.push_str(&self.period(usize::from(restarted), from.max(listed.start)..listed.end));
        out.push_str("</MPD>");
        out
    }

    /// The packager restarts with the encoder: the new MPD has the new Period only, which begins
    /// where the first ended and maps the source's own time with its `presentationTimeOffset`.
    fn period(&self, id: usize, listed: Range<usize>) -> String {
        let begin = if id == 0 { 0 } else { BEFORE };
        let start_us = self.chunks[..begin]
            .iter()
            .map(|c| c.duration_us)
            .sum::<i64>();
        let zero_us = samples_start_us(&self.chunks[begin].shifted(self.offset_us(begin)));
        let mut out = format!(
            "<Period id=\"{id}\" start=\"PT{:.6}S\">",
            start_us as f64 / SECOND_US as f64
        );
        for (video, mime, codecs) in [
            (true, "video", "avc1.4d400d"),
            (false, "audio", "mp4a.40.2"),
        ] {
            let mut lines = String::new();
            let mut scale = 0;
            for index in listed.clone() {
                let media = self.chunks[index].shifted(self.offset_us(index));
                let track = media
                    .tracks
                    .iter()
                    .find(|t| t.spec.config.is_video() == video)
                    .expect("the track");
                scale = track.spec.timescale.get();
                let ticks: i64 = track
                    .samples
                    .iter()
                    .map(|s| i64::from(s.timing.and_then(|t| t.duration()).unwrap_or(0)))
                    .sum();
                lines.push_str(&format!(
                    "<S t=\"{}\" d=\"{ticks}\"/>",
                    dts(&track.samples[0])
                ));
            }
            let id = &mime[..1];
            out.push_str(&format!(
                "<AdaptationSet contentType=\"{mime}\" mimeType=\"{mime}/mp4\" \
                 segmentAlignment=\"true\" startWithSAP=\"1\"><Representation id=\"{id}\" \
                 codecs=\"{codecs}\" bandwidth=\"90000\"><SegmentTemplate timescale=\"{scale}\" \
                 presentationTimeOffset=\"{}\" \
                 initialization=\"{id}-init.mp4\" media=\"{id}-$Time$.m4s\"><SegmentTimeline>\
                 {lines}</SegmentTimeline></SegmentTemplate></Representation></AdaptationSet>",
                to_ticks(zero_us, scale)
            ));
        }
        out.push_str("</Period>");
        out
    }

    /// Smooth chunks last two seconds and start at whole chunk numbers, so a jump is a whole number
    /// of them.
    fn smooth(&self, path: &str, now_us: u64) -> Option<Vec<u8>> {
        const CHUNK_S: u64 = 2;
        let number = |index: usize| {
            u64::try_from(self.offset_us(index)).expect("positive") / (CHUNK_S * SECOND_US)
                + index as u64
        };
        let mut listed = self.listed(now_us);
        if self.turn.jump_s < 0 && listed.end > BEFORE {
            listed.start = listed.start.max(BEFORE);
        }
        let listed: Vec<u64> = listed.map(number).collect();
        let Some((stream, start)) = smooth_live::requested(path) else {
            let runs = [listed[0]..listed[0] + 1, listed[0]..listed[0] + 1];
            let text =
                String::from_utf8(smooth_live::manifest(&runs, [CHUNK_S; 2], true)).expect("UTF-8");
            let ticks = CHUNK_S * smooth_live::TICKS_PER_SECOND;
            let one = format!("<c t=\"{}\" d=\"{ticks}\"/>", listed[0] * ticks);
            let all: String = listed
                .iter()
                .map(|n| format!("<c t=\"{}\" d=\"{ticks}\"/>", n * ticks))
                .collect();
            return Some(text.replace(&one, &all).into_bytes());
        };
        listed
            .contains(&(start / (CHUNK_S * smooth_live::TICKS_PER_SECOND)))
            .then(|| smooth_live::fragment(stream, start))
    }
}

fn config(pull: Pull, url: &str) -> Config {
    match pull {
        Pull::HlsTs | Pull::HlsMarked => {
            super::hls_pull::session_config(&super::hls_pull::HlsPullRoute::new("cam", url))
        }
        Pull::Dash => {
            super::dash_pull::session_config(&super::dash_pull::DashPullRoute::new("cam", url))
        }
        Pull::Smooth => super::smooth_pull::session_config(
            &super::smooth_pull::SmoothPullRoute::new("cam", url),
        ),
        Pull::TsHttp | Pull::Events => {
            let mut config =
                Config::for_profile(broadcast_core::Profile::Server, SourceKind::Auto).into_relay();
            config.kind = SourceKind::TsHttp;
            config
        }
    }
}

struct Rig {
    session: Session,
    driver: IngestDriver<EventIngest>,
    route: Arc<RouteHandle>,
    progress: DriverProgress,
    origin: Origin,
    wakes: BTreeSet<u64>,
    now_us: u64,
    body: Option<ConnId>,
    sent: usize,
    log: Vec<String>,
}

impl Rig {
    fn new(pull: Pull, turn: Turn, route: Arc<RouteHandle>) -> Self {
        let name = match pull {
            Pull::HlsTs | Pull::HlsMarked => "live.m3u8",
            Pull::Dash => "live.mpd",
            Pull::Smooth => "Manifest",
            Pull::TsHttp | Pull::Events => "live.ts",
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
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(64))
            .with_event_capacity(nz(16))
            .with_part_capacity(nz(256));
        let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
        Self {
            session,
            driver: IngestDriver::new(
                ingest,
                crate::source::base_ingest_config(handshake).with_trunk(trunk),
            ),
            route,
            progress: DriverProgress::new(),
            origin: Origin {
                pull,
                chunks: chunks(),
                turn,
            },
            wakes: BTreeSet::new(),
            now_us: 0,
            body: None,
            sent: 0,
            log: Vec::new(),
        }
    }

    fn now(&self) -> Instant {
        Instant::from_micros(self.now_us)
    }

    fn perform(&mut self) {
        while let Some(action) = self.session.poll(self.now()) {
            match action {
                Action::HttpRequest { conn, url, .. } => {
                    let headers = http::HeaderMap::new();
                    let now = self.now();
                    if self.origin.pull == Pull::TsHttp {
                        self.session
                            .on_response(conn, StatusCode::OK, &headers, now);
                        self.body = Some(conn);
                        continue;
                    }
                    let answer = self.origin.serve(url.as_str(), self.now_us);
                    self.log.push(format!(
                        "{} {} {}",
                        self.now_us / 1000,
                        url.path(),
                        answer.as_ref().map_or(0, Vec::len)
                    ));
                    let status = answer
                        .as_ref()
                        .map_or(StatusCode::NOT_FOUND, |_| StatusCode::OK);
                    self.session.on_response(conn, status, &headers, now);
                    if let Some(body) = answer {
                        self.session.on_data(conn, &body, now);
                    }
                    self.session.on_closed(conn, None, now);
                }
                Action::WakeAt(at) => {
                    self.wakes.insert(at.as_nanos().div_ceil(1_000));
                }
                Action::Close { .. } => self.body = None,
                other => panic!("not an action of this rig: {other:?}"),
            }
        }
    }

    async fn deliver(&mut self) {
        while let Some(event) = self.session.next_event() {
            match &event {
                Event::Discontinuity => self
                    .log
                    .push(format!("{} s discontinuity", self.now_us / SECOND_US)),
                Event::Error { kind, .. } => self
                    .log
                    .push(format!("{} s {kind:?}", self.now_us / SECOND_US)),
                Event::Status(status) => self
                    .log
                    .push(format!("{} s {status:?}", self.now_us / SECOND_US)),
                _ => {}
            }
            self.driver.feed(event, self.now());
        }
        advance_route(&mut self.driver, &self.route, &mut self.progress).await;
    }

    fn push_live(&mut self) {
        let count = self.origin.count(self.now_us);
        while self.sent < count {
            let index = self.sent;
            self.sent += 1;
            let media = self.origin.chunks[index].shifted(self.origin.offset_us(index));
            match (self.origin.pull, self.body) {
                (Pull::TsHttp, Some(conn)) => {
                    self.session.on_data(conn, &ts_of(&media), self.now());
                }
                (Pull::Events, _) => self.push_events(index, &media),
                _ => {}
            }
        }
    }

    /// The events of an engine that gives samples in time order.
    fn push_events(&mut self, index: usize, media: &Collected) {
        let now = self.now();
        if index == 0 {
            let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
            self.driver.feed(Event::Tracks(specs), now);
        }
        if index == BEFORE {
            self.driver.feed(Event::Discontinuity, now);
        }
        let mut samples: Vec<(i64, TrackId, Sample)> = Vec::new();
        for track in &media.tracks {
            let scale = track.spec.timescale.get();
            for s in &track.samples {
                samples.push((to_us(dts(s), scale), track.spec.track_id, s.clone()));
            }
        }
        samples.sort_by_key(|(at, ..)| *at);
        for (_, track, sample) in samples {
            self.driver.feed(
                Event::Sample {
                    track,
                    sample,
                    join: None,
                },
                now,
            );
        }
    }

    async fn run(&mut self) {
        let end = self.origin.ready_us(BEFORE + AFTER - 1) + 20 * SECOND_US;
        while self.now_us < end {
            for _ in 0..64 {
                self.perform();
                self.push_live();
                self.deliver().await;
            }
            let next_chunk = (LISTED..BEFORE + AFTER)
                .map(|i| self.origin.ready_us(i))
                .find(|at| *at > self.now_us);
            let next_wake = self.wakes.iter().copied().find(|at| *at > self.now_us);
            self.now_us = next_chunk
                .into_iter()
                .chain(next_wake)
                .min()
                .unwrap_or(end)
                .min(end);
        }
    }
}

fn route(container: Container, archive: Option<&std::path::Path>) -> Arc<RouteHandle> {
    let route = RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(Duration::from_secs(2))
            .with_part_target(Duration::from_millis(500))
            .with_window_segments(WINDOW),
    )
    .with_container(container);
    Arc::new(match archive {
        Some(root) => route.with_dvr(
            crate::dvr::DvrConfig::default()
                .with_enabled(true)
                .with_archive_root(root.to_string_lossy().into_owned())
                .with_retention_periods(16),
        ),
        None => route,
    })
}

fn outputs(container: Container) -> Vec<Arc<dyn Output>> {
    let hls: Arc<dyn Output> = Arc::new(HlsOutput::default());
    if container == Container::MpegTs {
        return vec![hls, Arc::new(CatchupOutput)];
    }
    vec![
        hls,
        Arc::new(DashOutput),
        Arc::new(LlDashOutput),
        Arc::new(SmoothOutput),
        Arc::new(CatchupOutput),
    ]
}

const TURNS: [Turn; 6] = [
    Turn {
        name: "none",
        jump_s: 0,
        silence_s: 0,
    },
    Turn {
        name: "forward-8s",
        jump_s: 8,
        silence_s: 0,
    },
    Turn {
        name: "forward-8s-after-8s",
        jump_s: 8,
        silence_s: 8,
    },
    Turn {
        name: "back-8s",
        jump_s: -8,
        silence_s: 0,
    },
    Turn {
        name: "forward-1h",
        jump_s: 3_600,
        silence_s: 0,
    },
    Turn {
        name: "back-1h",
        jump_s: -3_600,
        silence_s: 0,
    },
];

const PULLS: [Pull; 6] = [
    Pull::Dash,
    Pull::HlsTs,
    Pull::HlsMarked,
    Pull::Smooth,
    Pull::TsHttp,
    Pull::Events,
];

#[tokio::test]
async fn survey() {
    let keep = std::env::var("JUMP_SURVEY").ok();
    for container in [Container::Fmp4, Container::MpegTs] {
        for pull in PULLS {
            for turn in TURNS {
                let scratch = test_fixtures::process::scratch_dir("jump-survey");
                let route = route(container, Some(&scratch));
                let mut rig = Rig::new(pull, turn, Arc::clone(&route));
                rig.run().await;
                let mut streams = std::collections::HashMap::new();
                streams.insert("cam".to_string(), (route.clone(), outputs(container)));
                let app = crate::origin::router(Arc::new(crate::origin::AppState::new(streams)));
                let mut line = format!("{container:?} {pull:?} {}:", turn.name);
                for name in [
                    "media.m3u8",
                    "manifest.mpd",
                    "manifest-ll.mpd",
                    "Manifest",
                    "catchup.m3u8",
                ] {
                    let (status, body) =
                        crate::testutil::get_bytes(&app, &format!("/cam/{name}")).await;
                    if status != StatusCode::OK {
                        line.push_str(&format!(" {name}={status}"));
                        continue;
                    }
                    let text = String::from_utf8(body).expect("text");
                    let marks = if name.ends_with("m3u8") {
                        text.lines()
                            .filter(|l| *l == "#EXT-X-DISCONTINUITY")
                            .count()
                    } else {
                        text.matches("<Period ").count().saturating_sub(1)
                    };
                    let longest = text
                        .lines()
                        .filter_map(|l| {
                            l.strip_prefix("#EXTINF:")?
                                .trim_end_matches(',')
                                .parse::<f64>()
                                .ok()
                        })
                        .fold(0.0, f64::max);
                    line.push_str(&format!(
                        " {name}={marks}/n{}/max{longest:.2}",
                        text.matches("#EXTINF").count()
                    ));
                    if let Some(root) = &keep {
                        let dir = std::path::Path::new(root)
                            .join(format!("{container:?}-{pull:?}-{}", turn.name));
                        std::fs::create_dir_all(&dir).expect("dir");
                        std::fs::write(dir.join(name), text).expect("write");
                    }
                }
                eprintln!("{line}\n    {:?}", rig.log);
            }
        }
    }
    let _ = DamageKind::TimelineRepaired;
}
