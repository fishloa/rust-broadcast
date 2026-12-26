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
use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use media_plane::ingress::{HandshakePolicy, IngestDriver};
use test_harness::collect::{
    CollectMode, Collected, cmaf_from_media, media_from_mp4, media_from_ts,
};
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
/// What [`Rig::opened_only`] delivers of the new timeline.
const OPENED_US: i64 = 1_200_000;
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

/// The committed capture in chunks of about three seconds, each from a key frame to the next but one.
fn chunks() -> &'static [Chunk] {
    static CHUNKS: std::sync::OnceLock<Vec<Chunk>> = std::sync::OnceLock::new();
    CHUNKS.get_or_init(cut_chunks)
}

fn cut_chunks() -> Vec<Chunk> {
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
    /// How much later the audio comes than the video beside it, for [`Pull::Events`].
    audio_late_us: i64,
}

impl Turn {
    const fn new(name: &'static str, jump_s: i64, silence_s: u64) -> Self {
        Self {
            name,
            jump_s,
            silence_s,
            audio_late_us: 0,
        }
    }
}

struct Origin {
    pull: Pull,
    chunks: &'static [Chunk],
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
                 codecs=\"{codecs}\" bandwidth=\"90000\"><SegmentTemplate startNumber=\"{}\" timescale=\"{scale}\" \
                 presentationTimeOffset=\"{}\" \
                 initialization=\"{id}-init.mp4\" media=\"{id}-$Time$.m4s\"><SegmentTimeline>\
                 {lines}</SegmentTimeline></SegmentTemplate></Representation></AdaptationSet>",
                listed.start + 1,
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
    /// The delivery that brings the jump stops shortly after it.
    opened_only: bool,
}

impl Rig {
    fn new(pull: Pull, turn: Turn, route: Arc<RouteHandle>) -> Self {
        Self::with_ring(pull, turn, route, WINDOW)
    }

    fn with_ring(pull: Pull, turn: Turn, route: Arc<RouteHandle>, ring: usize) -> Self {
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
            .with_event_capacity(nz(16))
            .with_part_capacity(nz(256))
            .with_segment_capacity(crate::source::const_nz(ring));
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
            opened_only: false,
        }
    }

    fn now(&self) -> Instant {
        Instant::from_micros(self.now_us)
    }

    fn perform(&mut self) -> bool {
        let mut any = false;
        while let Some(action) = self.session.poll(self.now()) {
            any = true;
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
        any
    }

    async fn deliver(&mut self) {
        while let Some(event) = self.session.next_event() {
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
                (Pull::Events, _) => self.push_events(index),
                _ => {}
            }
        }
    }

    /// The events of an engine that gives samples in time order and reports the jump; around it the
    /// audio comes [`Turn::audio_late_us`] later than the video beside it.
    fn push_events(&mut self, index: usize) {
        let now = self.now();
        if index == 0 {
            let tracks = &self.origin.chunks[0].media.tracks;
            let specs = tracks.iter().map(|t| t.spec.clone()).collect();
            self.driver.feed(Event::Tracks(specs), now);
        }
        let together = match index + 1 {
            BEFORE => return,
            next if next == BEFORE + 1 => BEFORE - 1..next,
            next => index..next,
        };
        let mut samples: Vec<(i64, bool, TrackId, Sample)> = Vec::new();
        for chunk in together {
            let offset_us = self.origin.offset_us(chunk);
            let media = self.origin.chunks[chunk].shifted(offset_us);
            for track in &media.tracks {
                let scale = track.spec.timescale.get();
                let late_us = if index == BEFORE && !track.spec.config.is_video() {
                    self.origin.turn.audio_late_us
                } else {
                    0
                };
                samples.extend(track.samples.iter().map(|sample| {
                    let at = to_us(dts(sample), scale) - offset_us + late_us;
                    (at, chunk == BEFORE, track.spec.track_id, sample.clone())
                }));
            }
        }
        samples.sort_by_key(|(at, ..)| *at);
        if self.opened_only && index == BEFORE {
            let jump = self.origin.chunks[..BEFORE]
                .iter()
                .map(|c| c.duration_us)
                .sum::<i64>();
            let first = samples_start_us(&self.origin.chunks[0].media);
            samples.retain(|(at, ..)| *at < first + jump + OPENED_US);
        }
        let mut reported = index != BEFORE;
        for (_, after, track, sample) in samples {
            if after && !reported {
                reported = true;
                self.driver.feed(Event::Discontinuity, now);
            }
            let join = None;
            self.driver.feed(
                Event::Sample {
                    track,
                    sample,
                    join,
                },
                now,
            );
        }
    }

    async fn run(&mut self) {
        let end = self.origin.ready_us(BEFORE + AFTER - 1) + 20 * SECOND_US;
        while self.now_us < end {
            loop {
                let any = self.perform();
                self.push_live();
                self.deliver().await;
                if !any {
                    break;
                }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fmp4,
    /// fMP4 with the audio in a playlist of its own.
    SplitAudio,
    Ts,
    /// Classic TS as the configuration file has it unless it says otherwise.
    TsIdrOnly,
}

impl Kind {
    fn container(self) -> Container {
        match self {
            Self::Fmp4 | Self::SplitAudio => Container::Fmp4,
            Self::Ts | Self::TsIdrOnly => Container::MpegTs,
        }
    }
}

fn route(kind: Kind, archive: &std::path::Path) -> Arc<RouteHandle> {
    let dvr = crate::dvr::DvrConfig::default()
        .with_enabled(true)
        .with_archive_root(archive.to_string_lossy().into_owned())
        .with_retention_periods(16);
    Arc::new(unrecorded_route(kind, WINDOW).with_dvr(dvr))
}

fn unrecorded_route(kind: Kind, window: usize) -> RouteHandle {
    let mut config = RouteConfig::default()
        .with_target_duration(Duration::from_secs(2))
        .with_part_target(Duration::from_millis(500))
        .with_window_segments(window);
    if kind == Kind::SplitAudio {
        let rendition = hls_runtime::server::AudioRenditionDecl {
            uri: "audio.m3u8".into(),
            characteristics: Vec::new(),
            group_id: "audio".into(),
            name: "audio".into(),
            language: "und".into(),
            channels: None,
            default: true,
            autoselect: true,
        };
        let source = transmux::audio_profile::AudioTrackSelector::Index(0);
        config = config
            .with_audio_renditions(vec![rendition])
            .with_audio_rendition_sources(vec![source]);
    }
    let cut = if kind == Kind::TsIdrOnly {
        transmux::SegmentCutPolicy::IdrOnly
    } else {
        transmux::SegmentCutPolicy::AnyRap
    };
    RouteHandle::new(config)
        .with_container(kind.container())
        .with_ts_cut_policy(cut)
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

/// Segments of a route whose ring turns over within a run.
const SHORT_WINDOW: usize = 2;
const NONE: Turn = Turn::new("none", 0, 0);
const FORWARD: Turn = Turn::new("forward 8 s", 8, 0);
/// As much time passes as the timeline moves: from the sample times alone, lost media.
const FORWARD_LATE: Turn = Turn::new("forward 8 s after 8 s", 8, 8);
const BACK: Turn = Turn::new("back 8 s", -8, 0);
const FORWARD_HOUR: Turn = Turn::new("forward 1 h", 3_600, 0);
const BACK_HOUR: Turn = Turn::new("back 1 h", -3_600, 0);

const ALL: &[(Turn, bool)] = &[
    (NONE, false),
    (FORWARD, true),
    (FORWARD_LATE, true),
    (BACK, true),
    (FORWARD_HOUR, true),
    (BACK_HOUR, true),
];
/// A Smooth list that goes back by less than `max_copy_lag` is waited out like an old copy, and
/// played from where the timeline had stopped: the engine reports the restart, but no time jumps, so
/// the route marks nothing. A list that goes on after a pause is no jump to the engine.
const SMOOTH: &[(Turn, bool)] = &[
    (NONE, false),
    (FORWARD, true),
    (FORWARD_LATE, false),
    (BACK, false),
    (FORWARD_HOUR, true),
    (BACK_HOUR, true),
];
/// Every pull, and whether the route marks each turn.
const CASES: [(Pull, &[(Turn, bool)]); 6] = [
    (Pull::HlsTs, ALL),
    (Pull::HlsMarked, ALL),
    (Pull::Dash, ALL),
    (Pull::Smooth, SMOOTH),
    (Pull::TsHttp, ALL),
    (Pull::Events, ALL),
];

/// The longest distance between two key frames of the capture that are a segment target apart. The
/// last sample a TS demuxer gives before a forward jump lasts as long as the jump, and the segment
/// that ends with it says so: its media does too.
const LONGEST_S: f64 = 3.1;

/// The last part before a key frame of this capture is short with and without a jump: its pictures
/// are reordered, and a part ends where the reordering does.
const SHORT_PART: &str = "hls-part-duration-range";

struct Served {
    app: axum::Router,
}

impl Served {
    fn new(route: &Arc<RouteHandle>, kind: Kind) -> Self {
        let mut streams = std::collections::HashMap::new();
        streams.insert(
            "cam".to_string(),
            (Arc::clone(route), outputs(kind.container())),
        );
        Self {
            app: crate::origin::router(Arc::new(crate::origin::AppState::new(streams))),
        }
    }

    async fn text(&self, name: &str) -> String {
        let (status, body) = crate::testutil::get_bytes(&self.app, &format!("/cam/{name}")).await;
        assert_eq!(status, StatusCode::OK, "GET {name}");
        String::from_utf8(body).expect("text")
    }

    async fn playlist(&self, name: &str) -> broadcast_hls::MediaPlaylist {
        let text = self.text(name).await;
        let limits = test_harness::limits::hls();
        let mut report = media_doctor::Report::with_cap(100);
        media_doctor::check_hls_playlist(&text, &mut report, &limits);
        let findings = report.findings().iter();
        let findings: Vec<_> = findings.filter(|f| f.rule_id != SHORT_PART).collect();
        assert!(findings.is_empty(), "{name}: {findings:?}\n{text}");
        broadcast_hls::MediaPlaylist::parse(&text, &limits).expect("the playlist parses")
    }

    /// With `JUMP_DUMP` set, writes there what a player would fetch, for `mediastreamvalidator` and
    /// `ffprobe`.
    async fn dump(&self, case: &str, playlists: &[&str]) {
        let Ok(root) = std::env::var("JUMP_DUMP") else {
            return;
        };
        let dir = std::path::Path::new(&root).join(case.replace(' ', "-"));
        std::fs::create_dir_all(&dir).expect("dir");
        for name in playlists {
            let text = self.text(name).await;
            for line in text.lines() {
                let uri = line
                    .split_once("URI=\"")
                    .and_then(|(_, rest)| rest.split('"').next())
                    .or_else(|| (!line.starts_with('#') && !line.is_empty()).then_some(line));
                let Some(uri) = uri.filter(|_| !line.contains("PRELOAD-HINT")) else {
                    continue;
                };
                let (status, bytes) =
                    crate::testutil::get_bytes(&self.app, &format!("/cam/{uri}")).await;
                if status == StatusCode::OK {
                    std::fs::write(dir.join(uri), bytes).expect("write");
                }
            }
            std::fs::write(dir.join(name), text).expect("write");
        }
    }
}

fn marked(playlist: &broadcast_hls::MediaPlaylist) -> Vec<usize> {
    let segments = playlist.segments.iter().enumerate();
    segments
        .filter(|(_, s)| s.discontinuous)
        .map(|(index, _)| index)
        .collect()
}

fn assert_periods(case: &str, xml: &str, periods: usize) {
    let mpd = broadcast_dash::Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .expect("the MPD parses");
    assert_eq!(mpd.periods.len(), periods, "{case}:\n{xml}");
    let mut start = Duration::ZERO;
    for period in &mpd.periods {
        assert_eq!(period.start, Some(start), "{case}: a hole:\n{xml}");
        start += period.duration.unwrap_or_default();
    }
}

fn assert_smooth_goes_forward(case: &str, xml: &str) {
    let manifest =
        broadcast_smooth::SmoothManifest::parse(xml, test_harness::limits::smooth_limits())
            .expect("the Manifest parses");
    for stream in &manifest.streams {
        let chunks = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("chunks");
        for pair in chunks.windows(2) {
            assert!(pair[1].0 > pair[0].0, "{case}: {chunks:?}");
        }
    }
}

async fn assert_every_output(kind: Kind) {
    for (pull, turns) in CASES {
        for (turn, jumps) in turns {
            let case = format!("{kind:?} {pull:?} {}", turn.name);
            let scratch = test_fixtures::process::scratch_dir("pull-jump");
            let route = route(kind, &scratch);
            Rig::new(pull, *turn, Arc::clone(&route)).run().await;
            let served = Served::new(&route, kind);
            served.dump(&case, &["media.m3u8"]).await;
            let marks = usize::from(*jumps);
            let media = served.playlist("media.m3u8").await;
            let at = marked(&media);
            assert_eq!(at.len(), marks, "{case}: marks at {at:?}");
            let demuxed_ts = matches!(pull, Pull::HlsTs | Pull::HlsMarked | Pull::TsHttp);
            for (index, segment) in media.segments.iter().enumerate() {
                let lasts = segment.duration.get();
                let before_jump = demuxed_ts && at.first() == Some(&(index + 1));
                let spanned = if before_jump { turn.jump_s.max(0) } else { 0 };
                assert!(
                    lasts <= LONGEST_S + spanned as f64,
                    "{case}: segment {index} lasts {lasts} s"
                );
            }
            if let [at] = at[..]
                && pull == Pull::Events
            {
                let before: i64 = chunks()[..BEFORE].iter().map(|c| c.duration_us).sum();
                let before = before as f64 / SECOND_US as f64;
                let played: f64 = media.segments[..at].iter().map(|s| s.duration.get()).sum();
                assert!(
                    (played - before).abs() < 0.05,
                    "{case}: the mark is {played} s in, the jump {before} s"
                );
            }
            let archived = served.playlist("catchup.m3u8").await;
            assert_eq!(marked(&archived).len(), marks, "{case}: catch-up");
            if kind.container() == Container::Fmp4 {
                assert_periods(&case, &served.text("manifest.mpd").await, marks + 1);
                assert_periods(&case, &served.text("manifest-ll.mpd").await, marks + 1);
                assert_smooth_goes_forward(&case, &served.text("Manifest").await);
            }
        }
    }
}

#[tokio::test]
async fn a_jump_is_marked_once_on_every_fmp4_output() {
    assert_every_output(Kind::Fmp4).await;
}

#[tokio::test]
async fn a_jump_is_marked_once_on_every_ts_output() {
    assert_every_output(Kind::Ts).await;
}

#[tokio::test]
async fn a_jump_is_marked_once_on_every_idr_only_ts_output() {
    assert_every_output(Kind::TsIdrOnly).await;
}

/// The separate audio rendition carries the mark on the segment with the same number, whether its
/// samples cross the jump with the video, before it or after it.
/// The playlist is first asked for when the first segments have left the ring: that is no jump,
/// whatever the pull (#5254). A recorder would read them in time, so there is none.
#[tokio::test]
async fn a_playlist_first_asked_for_late_has_no_mark() {
    for kind in [Kind::Fmp4, Kind::Ts] {
        for (pull, _) in CASES {
            let case = format!("{kind:?} {pull:?}");
            let route = Arc::new(unrecorded_route(kind, SHORT_WINDOW));
            Rig::with_ring(pull, NONE, Arc::clone(&route), SHORT_WINDOW)
                .run()
                .await;
            let media = Served::new(&route, kind).playlist("media.m3u8").await;
            assert!(media.msn.value() > 0, "{case}: nothing has left the ring");
            assert_eq!(marked(&media), Vec::<usize>::new(), "{case}");
            assert_eq!(media.discontinuity_sequence, 0, "{case}");
        }
    }
}

#[tokio::test]
async fn a_separate_audio_rendition_is_marked_at_the_same_segment() {
    for turn in [NONE, FORWARD, FORWARD_LATE, BACK, FORWARD_HOUR] {
        for audio_late_us in [0, -800_000, 800_000] {
            let turn = Turn {
                audio_late_us,
                ..turn
            };
            let case = format!("audio {} late {audio_late_us}", turn.name);
            let scratch = test_fixtures::process::scratch_dir("pull-jump-audio");
            let route = route(Kind::SplitAudio, &scratch);
            Rig::new(Pull::Events, turn, Arc::clone(&route)).run().await;
            let served = Served::new(&route, Kind::SplitAudio);
            let video = served.playlist("media.m3u8").await;
            let audio = served.playlist("audio.m3u8").await;
            let marks = usize::from(turn.jump_s != 0);
            assert_eq!(marked(&video).len(), marks, "{case}");
            assert_eq!(audio.msn, video.msn, "{case}");
            assert_eq!(marked(&audio), marked(&video), "{case}");
        }
    }
}

/// A low-latency player has the first parts of the new timeline before their segment closes, so
/// the mark is there with them.
#[tokio::test]
async fn the_mark_comes_with_the_first_part_of_the_new_timeline() {
    let scratch = test_fixtures::process::scratch_dir("pull-jump-open");
    let route = route(Kind::SplitAudio, &scratch);
    let mut rig = Rig::new(Pull::Events, FORWARD, Arc::clone(&route));
    let served = Served::new(&route, Kind::SplitAudio);
    rig.now_us = rig.origin.ready_us(BEFORE);
    rig.opened_only = true;
    rig.push_live();
    rig.deliver().await;
    for name in ["media.m3u8", "audio.m3u8"] {
        let playlist = served.playlist(name).await;
        let open = playlist.open_segment.as_ref().expect("an open segment");
        assert!(
            marked(&playlist).is_empty(),
            "{name}: the new segment is open"
        );
        assert!(open.discontinuous, "{name}");
    }
}

/// One sample of a source, and when it arrives.
#[derive(Clone)]
struct Arrival {
    at_us: i64,
    video: bool,
    track: TrackId,
    sample: Sample,
}

/// The capture as an engine that gives samples as they are made delivers it.
fn arrivals() -> (Vec<transmux::TrackSpec>, Vec<Arrival>) {
    let media = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let first = samples_start_us(&media);
    let mut out = Vec::new();
    for track in &media.tracks {
        let scale = track.spec.timescale.get();
        out.extend(track.samples.iter().map(|sample| Arrival {
            at_us: to_us(dts(sample), scale) - first,
            video: track.spec.config.is_video(),
            track: track.spec.track_id,
            sample: sample.clone(),
        }));
    }
    out.sort_by_key(|a| a.at_us);
    (media.tracks.into_iter().map(|t| t.spec).collect(), out)
}

fn scale_of(specs: &[transmux::TrackSpec], track: TrackId) -> u32 {
    let spec = specs.iter().find(|s| s.track_id == track);
    spec.expect("announced").timescale.get()
}

fn shift(arrival: &mut Arrival, by_us: i64, specs: &[transmux::TrackSpec]) {
    let ticks = to_ticks(by_us, scale_of(specs, arrival.track));
    arrival.sample.timing.as_mut().expect("timed").shift(ticks);
}

/// Gives every sample the time to the next one of its track as its duration, as the demuxers of TS
/// video and of FLV do.
fn last_until_the_next(arrivals: &mut [Arrival]) {
    let mut last = std::collections::HashMap::new();
    for index in 0..arrivals.len() {
        let Some(before) = last.insert(arrivals[index].track, index) else {
            continue;
        };
        let ticks = dts(&arrivals[index].sample) - dts(&arrivals[before].sample);
        if let Some(ticks) = u32::try_from(ticks)
            .ok()
            .and_then(std::num::NonZeroU32::new)
        {
            let timing = arrivals[before].sample.timing.as_mut().expect("timed");
            *timing = timing.with_duration(ticks);
        }
    }
}

/// The first key frame a while into the capture.
fn turn_us(arrivals: &[Arrival]) -> i64 {
    let mut keys = arrivals
        .iter()
        .filter(|a| a.video && a.sample.flags.is_sync);
    keys.find(|a| a.at_us > 14_000_000)
        .expect("a key frame")
        .at_us
}

/// Where the media of one track in a segment starts and ends in the output, and its samples.
type Span = (f64, f64, usize);

#[derive(Debug)]
struct Segment {
    marked: bool,
    listed_s: f64,
    video: Option<Span>,
    audio: Option<Span>,
}

struct Player {
    kind: Kind,
    driver: IngestDriver<EventIngest>,
    route: Arc<RouteHandle>,
    progress: DriverProgress,
    served: Served,
    _archive: test_fixtures::process::Scratch,
}

impl Player {
    fn new(kind: Kind) -> Self {
        let archive = test_fixtures::process::scratch_dir("pull-jump-player");
        let route = route(kind, &archive);
        let turn = Turn::new("", 0, 0);
        let rig = Rig::new(Pull::Events, turn, Arc::clone(&route));
        Self {
            kind,
            driver: rig.driver,
            served: Served::new(&route, kind),
            route,
            progress: DriverProgress::new(),
            _archive: archive,
        }
    }

    async fn feed(&mut self, at_us: i64, event: Event) {
        let now = Instant::from_micros(u64::try_from(at_us).expect("positive"));
        self.driver.feed(event, now);
        advance_route(&mut self.driver, &self.route, &mut self.progress).await;
    }

    async fn sample(&mut self, arrival: Arrival) {
        let Arrival {
            at_us,
            track,
            sample,
            ..
        } = arrival;
        let join = None;
        self.feed(
            at_us,
            Event::Sample {
                track,
                sample,
                join,
            },
        )
        .await;
    }

    async fn segments(&self, name: &str) -> Vec<Segment> {
        let playlist = self.served.playlist(name).await;
        let mut out = Vec::new();
        for segment in &playlist.segments {
            let mut bytes = Vec::new();
            for uri in segment.map.iter().map(|m| &m.uri).chain([&segment.uri]) {
                let path = format!("/cam/{uri}");
                bytes.extend(crate::testutil::get_bytes(&self.served.app, &path).await.1);
            }
            let media = if self.kind.container() == Container::Fmp4 {
                media_from_mp4(&bytes, CollectMode::Seekable).expect("fMP4")
            } else {
                media_from_ts(&bytes).expect("TS")
            };
            let span = |video: bool| {
                let track = media
                    .tracks
                    .iter()
                    .find(|t| t.spec.config.is_video() == video && !t.samples.is_empty())?;
                let scale = f64::from(track.spec.timescale.get());
                let (first, last) = (&track.samples[0], track.samples.last()?);
                let lasts = last.timing.and_then(|t| t.duration()).unwrap_or(0);
                let end = dts(last) + i64::from(lasts);
                Some((
                    dts(first) as f64 / scale,
                    end as f64 / scale,
                    track.samples.len(),
                ))
            };
            out.push(Segment {
                marked: segment.discontinuous,
                listed_s: segment.duration.get(),
                video: span(true),
                audio: span(false),
            });
        }
        out
    }
}

fn marks(segments: &[Segment]) -> usize {
    segments.iter().filter(|s| s.marked).count()
}

/// Both kinds of media are in every segment and start and end together, but for a part of the
/// `late_s` that the audio comes after the video. The last picture of a TS segment has no duration to
/// tell the end from.
fn assert_together(kind: Kind, case: &str, segments: &[Segment], late_s: f64) {
    let ends_ignored = kind.container() == Container::MpegTs;
    for (index, segment) in segments.iter().enumerate() {
        let (Some(video), Some(audio)) = (segment.video, segment.audio) else {
            panic!("{case}: segment {index} lacks a track: {segment:?}");
        };
        let apart = |a: f64, b: f64| (a - b).abs() >= 0.15 + late_s;
        assert!(
            !apart(video.0, audio.0),
            "{case}: segment {index}: {segment:?}"
        );
        assert!(
            ends_ignored || !apart(video.1, audio.1),
            "{case}: segment {index}: {segment:?}"
        );
    }
}

/// No jump: pictures shown for longer than a jump threshold are not held back, and the audio stays
/// beside its picture.
#[tokio::test]
async fn slow_pictures_are_served_as_they_come() {
    const EVERY_US: i64 = 5_200_000;
    let (specs, all) = arrivals();
    let mut keys = all.iter().filter(|a| a.video && a.sample.flags.is_sync);
    let mut slides: Vec<Arrival> = all.iter().filter(|a| !a.video).cloned().collect();
    let end = slides.last().expect("audio").at_us;
    let first = all.iter().find(|a| a.video).expect("video").at_us;
    for at_us in (first..end).step_by(usize::try_from(EVERY_US).expect("fits")) {
        let mut key = keys.next().expect("a key frame").clone();
        let by_us = at_us - key.at_us;
        shift(&mut key, by_us, &specs);
        slides.push(Arrival { at_us, ..key });
    }
    slides.sort_by_key(|a| a.at_us);
    last_until_the_next(&mut slides);
    for kind in [Kind::Fmp4, Kind::Ts, Kind::TsIdrOnly] {
        let mut player = Player::new(kind);
        player.feed(0, Event::Tracks(specs.clone())).await;
        let mut pictures = 0;
        for slide in slides.clone() {
            pictures += usize::from(slide.video);
            let video = slide.video;
            player.sample(slide).await;
            if video && pictures > 1 && kind == Kind::Fmp4 {
                let listed = player.segments("media.m3u8").await.len();
                assert_eq!(listed, pictures - 1, "each picture closes the one before");
            }
        }
        let segments = player.segments("media.m3u8").await;
        assert_eq!(marks(&segments), 0, "{kind:?}");
        assert!(
            segments.len() + 2 >= pictures,
            "{kind:?}: {}",
            segments.len()
        );
        assert_together(kind, &format!("{kind:?}"), &segments, 0.0);
    }
}

/// A demuxer that gives the last picture and the last audio frame before a jump the length of it
/// (FLV) leaves both tracks on one timeline after it.
#[tokio::test]
async fn audio_and_video_stay_together_when_both_span_the_jump() {
    for jump_us in [8_000_000, 3_600_000_000] {
        let (specs, mut all) = arrivals();
        let turn = turn_us(&all);
        for arrival in all.iter_mut().filter(|a| a.at_us >= turn) {
            shift(arrival, jump_us, &specs);
        }
        last_until_the_next(&mut all);
        for kind in [Kind::Fmp4, Kind::Ts, Kind::TsIdrOnly] {
            let mut player = Player::new(kind);
            player.feed(0, Event::Tracks(specs.clone())).await;
            for arrival in all.clone() {
                player.sample(arrival).await;
            }
            let segments = player.segments("media.m3u8").await;
            assert_eq!(marks(&segments), 1, "{kind:?} {jump_us}");
            assert_together(kind, &format!("{kind:?} {jump_us}"), &segments, 0.0);
        }
    }
}

/// Audio that comes later than the video by more than half a short jump back is neither held back
/// nor moved, whether the jump is over the threshold or under it.
#[tokio::test]
async fn late_audio_keeps_its_place_at_a_short_jump_back() {
    const LATE_US: i64 = 1_500_000;
    for (jump_us, expect) in [
        (-900_000, 0),
        (-1_200_000, 1),
        (-2_000_000, 1),
        (-3_000_000, 1),
    ] {
        let (specs, mut all) = arrivals();
        let turn = turn_us(&all);
        for arrival in &mut all {
            if arrival.at_us >= turn {
                shift(arrival, jump_us, &specs);
            }
            if !arrival.video {
                arrival.at_us += LATE_US;
            }
        }
        all.sort_by_key(|a| a.at_us);
        for kind in [Kind::Fmp4, Kind::Ts, Kind::TsIdrOnly] {
            let case = format!("{kind:?} {jump_us}");
            let mut player = Player::new(kind);
            player.feed(0, Event::Tracks(specs.clone())).await;
            for arrival in all.clone() {
                player.sample(arrival).await;
            }
            let segments = player.segments("media.m3u8").await;
            assert_eq!(marks(&segments), expect, "{case}");
            assert_together(
                kind,
                &case,
                &segments[1..],
                LATE_US as f64 / SECOND_US as f64,
            );
        }
    }
}

/// The video comes back under another track id: a jump reported for it is marked once, and the
/// first new segment has its audio.
#[tokio::test]
async fn a_jump_with_a_new_video_track_is_marked_once_and_keeps_its_audio() {
    const NEW_VIDEO: TrackId = TrackId::new(900);
    for jump_us in [8_000_000, -8_000_000, 3_600_000_000] {
        for kind in [Kind::Fmp4, Kind::SplitAudio] {
            let case = format!("{kind:?} {jump_us}");
            let (specs, all) = arrivals();
            let turn = turn_us(&all);
            let mut renewed = specs.clone();
            for spec in renewed.iter_mut().filter(|s| s.config.is_video()) {
                spec.track_id = NEW_VIDEO;
            }
            let mut player = Player::new(kind);
            player.feed(0, Event::Tracks(specs.clone())).await;
            let mut turned = false;
            for mut arrival in all {
                if arrival.at_us >= turn {
                    if !std::mem::replace(&mut turned, true) {
                        player.feed(turn, Event::Discontinuity).await;
                        player.feed(turn, Event::Tracks(renewed.clone())).await;
                    }
                    shift(&mut arrival, jump_us, &specs);
                    if arrival.video {
                        arrival.track = NEW_VIDEO;
                    }
                }
                player.sample(arrival).await;
            }
            let segments = player.segments("media.m3u8").await;
            assert_eq!(marks(&segments), 1, "{case}: {segments:#?}");
            if kind == Kind::Fmp4 {
                let new = segments.iter().find(|s| s.marked).expect("marked");
                let audio = new.audio.expect("audio in the first new segment");
                assert!(
                    (audio.1 - audio.0 - new.listed_s).abs() < 0.15,
                    "{case}: {new:?}"
                );
            }
        }
    }
}

/// The source gives its video another track id in the middle of a group, with and without a jump
/// (issue #5265): every output goes on after one mark, and audio and video stay together.
#[tokio::test]
async fn a_replaced_video_track_is_marked_once_on_every_output() {
    const NEW_VIDEO: TrackId = TrackId::new(900);
    const INTO_THE_GROUP_US: i64 = 700_000;
    const UNTIL_US: i64 = 30_000_000;
    for jump_us in [0, -8_000_000] {
        for kind in [Kind::Fmp4, Kind::SplitAudio, Kind::Ts, Kind::TsIdrOnly] {
            let case = format!("{kind:?} {jump_us}");
            let (specs, all) = arrivals();
            let turn = turn_us(&all) + INTO_THE_GROUP_US;
            let mut renewed = specs.clone();
            for spec in renewed.iter_mut().filter(|s| s.config.is_video()) {
                spec.track_id = NEW_VIDEO;
            }
            let mut player = Player::new(kind);
            player.feed(0, Event::Tracks(specs.clone())).await;
            let mut turned = false;
            for mut arrival in all.into_iter().take_while(|a| a.at_us < UNTIL_US) {
                if arrival.at_us >= turn {
                    if !std::mem::replace(&mut turned, true) {
                        if jump_us != 0 {
                            player.feed(turn, Event::Discontinuity).await;
                        }
                        player.feed(turn, Event::Tracks(renewed.clone())).await;
                    }
                    shift(&mut arrival, jump_us, &specs);
                    if arrival.video {
                        arrival.track = NEW_VIDEO;
                    }
                }
                player.sample(arrival).await;
            }
            for name in ["media.m3u8", "catchup.m3u8"] {
                let segments = player.segments(name).await;
                assert_eq!(marks(&segments), 1, "{case} {name}: {segments:#?}");
                let at = segments.iter().position(|s| s.marked).expect("marked");
                assert!(segments.len() >= at + 4, "{case} {name}: {segments:#?}");
                assert!(segments[at..].iter().all(|s| s.video.is_some()), "{case}");
                if kind == Kind::SplitAudio {
                    continue;
                }
                for segment in &segments[at + 1..] {
                    let (video, audio) = (segment.video.expect("video"), segment.audio);
                    let apart = (audio.expect("audio").0 - video.0).abs();
                    assert!(apart < 0.1, "{case} {name}: {segment:?}");
                }
            }
            if kind == Kind::SplitAudio {
                let video = player.segments("media.m3u8").await;
                let audio = player.segments("audio.m3u8").await;
                for (video, audio) in video.iter().zip(&audio) {
                    assert_eq!(video.marked, audio.marked, "{case}: {audio:?}");
                    let (video, audio) = (video.video.expect("video"), audio.audio);
                    let apart = (audio.expect("audio").0 - video.0).abs();
                    assert!(apart < 0.1, "{case}: {video:?} {audio:?}");
                }
            }
            if kind.container() == Container::Fmp4 {
                for name in ["manifest.mpd", "manifest-ll.mpd"] {
                    assert_periods(&case, &player.served.text(name).await, 2);
                }
                let manifest = player.served.text("Manifest").await;
                assert_smooth_goes_forward(&case, &manifest);
            }
        }
    }
}
