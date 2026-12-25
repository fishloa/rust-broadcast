//! The two rules of the byte limit on read-ahead (#5167), for every kind of source that uses the
//! gate: what the player has not played stays under the limit plus the units in flight, and a
//! reader whose player has nothing left is never left paused, whatever the last reported position.
//! It takes both RTSP versions, so it is built with the feature `rtsp2`.

use std::collections::{BTreeMap, VecDeque};

use broadcast_client::{Action, Config, ConnId, Event, ReadAhead, Session, SourceKind};
use broadcast_common::clock33::PCR_HZ;
use broadcast_core::stage::Instant;
use url::Url;

use crate::support;
use crate::support::read_ahead_pace::clock;
use crate::support::rtsp_script::{self, Request, V1};

const TICKS_PER_US: i128 = 27;
const TS_PACKET: usize = 188;
const TS_CHUNK: usize = 87 * TS_PACKET;
const TS_URL: &str = "http://origin.test/record.ts";
const HLS_URL: &str = "http://origin.test/hls/index.m3u8";
const DASH_URL: &str = "http://origin.test/dash/list.mpd";
const SMOOTH_URL: &str = "http://origin.test/Manifest";
const JUNK_BYTES: usize = 100 * 1024;
/// One HLS segment: 835 TS packets, about five seconds of the 40 s fixture.
const HLS_SEGMENT: usize = 835 * TS_PACKET;
const STEP_US: u64 = 5_000;
const PLAY_STEPS: usize = 12_000;
/// A host that reports nothing more still wakes the session when it asks for it.
const QUIET_US: u64 = 5_000_000;
/// Short enough that 200 of them stay under the stall timers.
const TICK_US: u64 = 20_000;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

/// One body or connection the origin is sending.
struct Sending {
    conn: ConnId,
    bytes: Vec<u8>,
    at: usize,
    answered: bool,
}

/// What the origin answers to a URL.
type Origin = Box<dyn FnMut(&str) -> Vec<u8>>;

struct Rig {
    session: Session,
    now: u64,
    chunk: usize,
    answer: Origin,
    rtsp: Option<(String, String)>,
    /// Where the interleaved media starts in what the RTSP server sends.
    media_from: usize,
    sending: VecDeque<Sending>,
    paused: bool,
    media_requests: usize,
    scales: BTreeMap<u32, u32>,
    /// Presentation end and size of every delivered sample the player has not passed.
    unplayed: Vec<(i128, usize)>,
    start: Option<i128>,
    end: i128,
    position: Option<i128>,
    samples: usize,
    peak: usize,
    /// The most the units in flight can add: every media body being sent at once, or one read
    /// and the largest sample of a connection.
    unit: usize,
    wake: Option<u64>,
}

impl Rig {
    fn new(url: &str, config: Config, chunk: usize, answer: Origin) -> Self {
        Self {
            session: Session::open(Url::parse(url).unwrap(), config, ts(0)).unwrap(),
            now: 0,
            chunk,
            answer,
            rtsp: None,
            media_from: 0,
            sending: VecDeque::new(),
            paused: false,
            media_requests: 0,
            scales: BTreeMap::new(),
            unplayed: Vec::new(),
            start: None,
            end: 0,
            position: None,
            samples: 0,
            peak: 0,
            unit: 0,
            wake: None,
        }
    }

    fn collect(&mut self) {
        while let Some(action) = self.session.poll(ts(self.now)) {
            match action {
                Action::HttpRequest { conn, url, .. } => {
                    let bytes = (self.answer)(url.as_str());
                    if is_media(url.as_str()) {
                        self.media_requests += 1;
                    }
                    self.sending.push_back(Sending {
                        conn,
                        bytes,
                        at: 0,
                        answered: false,
                    });
                    if url.as_str() != TS_URL {
                        let in_flight = self.sending.iter().map(|s| s.bytes.len()).sum();
                        self.unit = self.unit.max(in_flight);
                    }
                }
                Action::TcpConnect { conn, .. } => {
                    self.sending.push_back(Sending {
                        conn,
                        bytes: Vec::new(),
                        at: 0,
                        answered: true,
                    });
                    self.session.on_connected(conn);
                }
                Action::Send { bytes, .. } => self.rtsp_answer(&bytes),
                Action::PauseRead { .. } => self.paused = true,
                Action::ResumeRead { .. } => self.paused = false,
                Action::Close { conn } => self.sending.retain(|s| s.conn != conn),
                Action::WakeAt(at) => {
                    let at = at.as_nanos().div_ceil(1_000);
                    if at > self.now {
                        self.wake = Some(self.wake.map_or(at, |wake| wake.min(at)));
                    }
                }
                _ => {}
            }
        }
        while let Some(event) = self.session.next_event() {
            self.observe(&event);
        }
    }

    /// The scripted RTSP server: its answers queue behind the media already sent, as in a socket.
    fn rtsp_answer(&mut self, bytes: &[u8]) {
        let Some((version, sdp)) = &self.rtsp else {
            return;
        };
        for head in String::from_utf8_lossy(bytes)
            .split("\r\n\r\n")
            .filter(|h| !h.is_empty())
        {
            let request = Request {
                at: self.now,
                host: String::new(),
                connection: 1,
                head: head.to_string(),
            };
            let answer = rtsp_script::ok(version, &request, sdp);
            if let Some(connection) = self.sending.front_mut() {
                connection.bytes.extend(answer);
            }
        }
    }

    fn observe(&mut self, event: &Event) {
        match event {
            Event::Tracks(specs) => {
                for spec in specs {
                    self.scales
                        .insert(spec.track_id.value(), spec.timescale.get());
                }
            }
            Event::Sample { track, sample, .. } => {
                let scale = i128::from(self.scales[&track.value()]);
                let timing = sample.timing.expect("a timed sample");
                let pts = i128::from(timing.pts().expect("a PTS"));
                let duration = i128::from(timing.duration().unwrap_or(0));
                let ticks = |units: i128| units * i128::from(PCR_HZ) / scale;
                self.start.get_or_insert(ticks(pts));
                self.end = self.end.max(ticks(pts + duration));
                self.unplayed
                    .push((ticks(pts + duration), sample.data.len()));
                self.samples += 1;
                if self.chunk > 0 && self.media_requests == 0 {
                    self.unit = self.unit.max(sample.data.len() + self.chunk);
                }
            }
            _ => {}
        }
    }

    /// Send one chunk of the next body, if the host reads.
    fn send(&mut self) {
        if self.paused {
            return;
        }
        let Some(mut sending) = self.sending.pop_front() else {
            return;
        };
        if !sending.answered {
            sending.answered = true;
            let headers = if sending.bytes.first() == Some(&0x47) {
                support::ts_content_type()
            } else {
                http::HeaderMap::new()
            };
            self.session
                .on_response(sending.conn, support::status(200), &headers, ts(self.now));
        }
        let end = (sending.at + self.chunk).min(sending.bytes.len());
        let piece = sending.bytes[sending.at..end].to_vec();
        sending.at = end;
        if !piece.is_empty() {
            self.session.on_data(sending.conn, &piece, ts(self.now));
        }
        if end == sending.bytes.len() && self.rtsp.is_none() {
            self.collect();
            self.session.on_closed(sending.conn, None, ts(self.now));
            self.paused = false;
        } else {
            self.sending.push_back(sending);
        }
        self.collect();
    }

    fn report(&mut self, position: i128) {
        self.position = Some(position);
        self.unplayed.retain(|(end, _)| *end > position);
        let ticks = u64::try_from(position).expect("a position on the clock");
        self.session
            .on_playback_position(Some(clock(ticks)), ts(self.now));
        self.collect();
    }

    /// One step of a player at normal speed on a source that sends as fast as it is read.
    fn play(&mut self) {
        self.collect();
        self.send();
        self.now += STEP_US;
        if let Some(start) = self.start {
            let next = self.position.unwrap_or(start) + i128::from(STEP_US) * TICKS_PER_US;
            self.report(next.min(self.end));
        }
        self.collect();
        let unplayed = self.unplayed.iter().map(|(_, len)| len).sum();
        self.peak = self.peak.max(unplayed);
    }

    /// Let the clock run with nothing but the wakes the session asked for.
    fn wait(&mut self, us: u64) {
        let until = self.now + us;
        while let Some(at) = self.wake.filter(|at| *at <= until) {
            self.wake = None;
            self.now = at;
            self.collect();
        }
        self.now = until;
    }
}

fn is_media(url: &str) -> bool {
    url.contains("/seg") || url.contains("Fragments(")
}

fn limited(mut config: Config, kind: SourceKind, cap: u64) -> Config {
    config.kind = kind;
    config.ts_http = config.ts_http.with_read_ahead(ReadAhead::bytes(cap));
    config
}

fn recording() -> Vec<u8> {
    test_fixtures::read("ts/h264-aac-40s.ts")
}

fn ts_http(cap: u64) -> Rig {
    let mut body = recording();
    Rig::new(
        TS_URL,
        limited(test_harness::client::config(), SourceKind::TsHttp, cap),
        TS_CHUNK,
        Box::new(move |_| std::mem::take(&mut body)),
    )
}

fn hls(cap: u64, in_flight: Option<usize>) -> Rig {
    let segments: Vec<Vec<u8>> = recording()
        .chunks(HLS_SEGMENT)
        .map(<[u8]>::to_vec)
        .collect();
    let mut playlist = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n",
    );
    for n in 0..segments.len() {
        playlist.push_str(&format!("#EXTINF:5.000,\nseg{n}.ts\n"));
    }
    playlist.push_str("#EXT-X-ENDLIST\n");
    let mut config = limited(test_harness::client::config(), SourceKind::Hls, cap);
    if let Some(in_flight) = in_flight {
        config.max_inflight_segments = in_flight;
    }
    Rig::new(
        HLS_URL,
        config,
        4 * 1024,
        Box::new(move |url| {
            let n = url
                .rsplit("/seg")
                .next()
                .and_then(|n| n.trim_end_matches(".ts").parse::<usize>().ok());
            n.map_or_else(|| playlist.clone().into_bytes(), |n| segments[n].clone())
        }),
    )
}

fn dash(cap: u64) -> Rig {
    Rig::new(
        DASH_URL,
        limited(test_harness::client::config(), SourceKind::Dash, cap),
        4 * 1024,
        Box::new(|url| {
            let name = url.rsplit('/').next().unwrap_or_default();
            test_fixtures::read(&format!("dash/segmentlist/{name}"))
        }),
    )
}

fn smooth(cap: u64) -> Rig {
    Rig::new(
        SMOOTH_URL,
        limited(test_harness::client::config(), SourceKind::Smooth, cap),
        4 * 1024,
        Box::new(|url| {
            let name = url.trim_start_matches("http://origin.test/");
            test_fixtures::read(&format!("smooth/av/{name}"))
        }),
    )
}

/// `answers` bytes of keep-alive answers stand in the socket before the second half of the media.
fn rtsp(version: &str, cap: u64, answers: usize) -> Rig {
    let (sdp, frames) = rtsp_script::fixture();
    let config = crate::support::rtsp_host::quiet_config();
    let config = if version == rtsp_script::V2 {
        use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
        config.with_rtsp_version(RtspVersionPolicy::Rtsp2Only(Rtsp2Settings::preset(
            broadcast_core::Profile::Device,
        )))
    } else {
        config
    };
    let mut rig = Rig::new(
        rtsp_script::URL,
        limited(config, SourceKind::Rtsp, cap),
        2 * 1024,
        Box::new(|_| Vec::new()),
    );
    rig.rtsp = Some((version.to_string(), sdp));
    while !rig.session_plays() {
        rig.collect();
        rig.send();
    }
    let half = frames.len() / 2;
    let mut media = frames[..half].concat();
    let answer = format!("{version} 200 OK\r\nCSeq: 99999\r\n\r\n");
    media.extend(answer.repeat(answers / answer.len()).bytes());
    media.extend(frames[half..].concat());
    rig.media_from = rig.sending[0].bytes.len();
    rig.sending[0].bytes.extend(media);
    rig
}

/// The end of the interleaved frame that `at` lies in; the frames start at `from`.
fn frame_end(bytes: &[u8], from: usize, at: usize) -> usize {
    let mut frame = from;
    while frame < at {
        let len = [bytes[frame + 2], bytes[frame + 3]];
        frame += 4 + usize::from(u16::from_be_bytes(len));
    }
    frame
}

impl Rig {
    /// Read the interleaved frame the last read ended in.
    fn finish_frame(&mut self) {
        let sending = &mut self.sending[0];
        let end = frame_end(&sending.bytes, self.media_from, sending.at);
        let rest = sending.bytes[sending.at..end].to_vec();
        sending.at = end;
        self.session.on_data(sending.conn, &rest, ts(self.now));
        self.collect();
    }

    /// Put bytes that belong to no media, far more than the limit, in front of what a connection
    /// sends next: null packets, or the answers to the keep-alives of a long pause.
    fn junk_comes_next(&mut self) {
        let Some(connection) = self.sending.front_mut() else {
            return;
        };
        let (at, junk) = if let Some((version, _)) = &self.rtsp {
            let frame = frame_end(&connection.bytes, self.media_from, connection.at);
            let answer = format!("{version} 200 OK\r\nCSeq: 99999\r\n\r\n");
            (frame, answer.repeat(JUNK_BYTES / answer.len()).into_bytes())
        } else {
            let mut null = [0xFF; TS_PACKET];
            null[..4].copy_from_slice(&[0x47, 0x1F, 0xFF, 0x10]);
            (connection.at, null.repeat(JUNK_BYTES / TS_PACKET))
        };
        connection.bytes.splice(at..at, junk);
    }

    /// Every answer up to the one to `PLAY` was read.
    fn session_plays(&self) -> bool {
        self.sending
            .front()
            .is_some_and(|c| c.at == c.bytes.len() && c.at > 0 && !self.scales.is_empty())
    }
}

type Source = (&'static str, Box<dyn Fn(u64) -> Rig>);

fn sources() -> Vec<Source> {
    vec![
        ("TS over HTTP", Box::new(ts_http)),
        ("HLS, one request", Box::new(|cap| hls(cap, Some(1)))),
        ("HLS, a window of requests", Box::new(|cap| hls(cap, None))),
        ("DASH", Box::new(dash)),
        ("Smooth", Box::new(smooth)),
        ("RTSP 1.0", Box::new(|cap| rtsp(V1, cap, 0))),
        ("RTSP 2.0", Box::new(|cap| rtsp(rtsp_script::V2, cap, 0))),
    ]
}

#[test]
fn unplayed_media_stays_under_the_limit_plus_the_units_in_flight() {
    for (name, open) in sources() {
        let mut unpaced = open(u64::MAX / 2);
        for _ in 0..PLAY_STEPS {
            unpaced.play();
        }
        let all = unpaced.samples;
        for cap in [20 * 1024, 64 * 1024, 128 * 1024] {
            let mut rig = open(cap);
            for _ in 0..PLAY_STEPS {
                rig.play();
            }
            let bound = usize::try_from(cap).unwrap() + rig.unit;
            eprintln!(
                "{name}, limit {cap}: peak {} of {bound} bytes, {} samples",
                rig.peak, rig.samples
            );
            assert!(
                rig.peak <= bound,
                "{name}, limit {cap}: {} unplayed bytes, over {bound}",
                rig.peak
            );
            assert!(
                rig.position.is_some_and(|at| at >= rig.end) && !rig.paused,
                "{name}, limit {cap}: the player did not reach the end of what was sent"
            );
            assert_eq!(
                rig.samples, all,
                "{name}, limit {cap}: the source was not read out"
            );
        }
    }
}

fn closed_gate(name: &str, rig: &mut Rig) {
    for _ in 0..PLAY_STEPS {
        rig.collect();
        rig.send();
        if rig.position.is_none()
            && let Some(start) = rig.start
        {
            rig.report(start);
        }
        rig.now += STEP_US;
        let idle = rig.sending.is_empty() || rig.paused;
        if rig.samples > 0 && idle {
            return;
        }
    }
    panic!("{name}: the gate never closed");
}

#[test]
fn a_player_that_stands_still_before_the_end_keeps_every_source_waiting() {
    for (name, open) in sources() {
        let mut rig = open(20 * 1024);
        closed_gate(name, &mut rig);
        let (samples, requests) = (rig.samples, rig.media_requests);
        rig.wait(QUIET_US);
        for _ in 0..100 {
            rig.send();
        }
        assert_eq!(
            (rig.samples, rig.media_requests),
            (samples, requests),
            "{name}: the source was read past a player that stands still"
        );
    }
}

#[test]
fn a_last_position_just_short_of_the_end_never_leaves_a_reader_paused() {
    for (name, open) in sources() {
        for short_of_the_end in [0, 1, 33 * 27_000] {
            let mut rig = open(20 * 1024);
            closed_gate(name, &mut rig);
            rig.junk_comes_next();
            let (samples, requests) = (rig.samples, rig.media_requests);
            rig.report(rig.end - short_of_the_end);
            for _ in 0..200 {
                rig.wait(TICK_US);
                rig.send();
            }
            assert!(
                rig.samples > samples + 5 || rig.media_requests > requests,
                "{name}: {short_of_the_end} ticks short of the end the source stays paused"
            );
        }
    }
}

#[test]
fn answers_in_the_socket_never_hold_an_rtsp_reader() {
    let versions = [V1, rtsp_script::V2];
    for version in versions {
        let cap = 12 * 1024;
        let mut plain = rtsp(version, cap, 0);
        let mut delayed = rtsp(version, cap, JUNK_BYTES);
        for _ in 0..PLAY_STEPS {
            plain.play();
            delayed.play();
        }
        assert!(plain.samples > 0);
        assert_eq!(delayed.samples, plain.samples, "{version}");
        assert!(delayed.peak <= plain.peak + delayed.unit, "{version}");
    }
}

/// Data and subtitle tracks have no place on the audio and video timeline the gate measures: their
/// samples count with the next audio or video sample, and a stream of nothing else is not paced.
#[test]
fn a_stream_of_data_tracks_only_is_not_paced() {
    let mut body = test_fixtures::read("ts/scte35-other-pid.ts");
    let mut rig = Rig::new(
        TS_URL,
        limited(
            test_harness::client::config(),
            SourceKind::TsHttp,
            10 * 1024,
        ),
        4 * 1024,
        Box::new(move |_| std::mem::take(&mut body)),
    );
    rig.collect();
    let mut sending = rig.sending.pop_front().expect("the request");
    rig.session.on_response(
        sending.conn,
        support::status(200),
        &support::ts_content_type(),
        ts(0),
    );
    let (mut specs, mut delivered) = (0, 0);
    let body = std::mem::take(&mut sending.bytes);
    for chunk in body.chunks(rig.chunk).map(Some).chain([None]) {
        match chunk {
            Some(chunk) => rig.session.on_data(sending.conn, chunk, ts(0)),
            None => rig.session.on_closed(sending.conn, None, ts(0)),
        }
        while let Some(action) = rig.session.poll(ts(0)) {
            assert!(
                !matches!(action, Action::PauseRead { .. }),
                "a data stream was paused"
            );
        }
        while let Some(event) = rig.session.next_event() {
            match event {
                Event::Tracks(tracks) => {
                    assert!(
                        tracks
                            .iter()
                            .all(|t| !t.config.is_video() && !t.config.is_audio())
                    );
                    specs += tracks.len();
                }
                Event::Sample { .. } => delivered += 1,
                _ => {}
            }
        }
    }
    assert!(delivered > 0, "the data was delivered");
    assert!(specs > 0, "the fixture carries a data track");
}

/// Samples wait in the session until the tracks of a TS stream are known. They count while they wait,
/// so the first delivery does not bring more than the limit and one read.
#[test]
fn samples_that_wait_for_the_other_tracks_count() {
    let cap = 300 * 1024;
    let read = 64 * 1024;
    let mut rig = Rig::new(
        TS_URL,
        limited(test_harness::client::config(), SourceKind::TsHttp, cap),
        read,
        Box::new(|_| test_fixtures::read("ts/france2.ts")),
    );
    rig.collect();
    while !rig.paused {
        assert!(rig.sending.front().is_some_and(|s| s.at < s.bytes.len()));
        rig.send();
    }
    assert_eq!(rig.samples, 0, "the first tracks wait for the others");
    assert!(rig.sending[0].at <= usize::try_from(cap).unwrap() + read);
}

/// A player that has media and stands still, and then only bytes that are no media.
#[test]
fn answers_and_sender_reports_never_close_the_gate_of_an_rtsp_session() {
    let versions = [V1, rtsp_script::V2];
    for version in versions {
        let mut rig = rtsp(version, 60 * 1024, 0);
        while rig.unplayed.iter().map(|(_, len)| len).sum::<usize>() < 35 * 1024 {
            rig.send();
        }
        rig.report(rig.start.expect("media"));
        rig.finish_frame();
        let conn = rig.sending[0].conn;
        let report = crate::support::rtsp_host::sender_report_frame(1, 0x1234_5678, 0);
        let answer = format!("{version} 200 OK\r\nCSeq: 99999\r\n\r\n").into_bytes();
        for junk in [report, answer] {
            for _ in 0..JUNK_BYTES / junk.len() {
                rig.session.on_data(conn, &junk, ts(rig.now));
                rig.collect();
            }
        }
        assert!(!rig.paused, "{version}: bytes that are no media paused it");
    }
}

fn pid_of(packet: &[u8]) -> u16 {
    u16::from_be_bytes([packet[1] & 0x1F, packet[2]])
}

/// The PIDs whose PES packets open with `stream_id`.
fn pids_of_stream(ts: &[u8], stream_id: u8) -> Vec<u16> {
    let mut pids: Vec<u16> = ts
        .chunks(TS_PACKET)
        .filter(|p| {
            let payload = if p[3] & 0x20 != 0 {
                5 + usize::from(p[4])
            } else {
                4
            };
            p[1] & 0x40 != 0
                && p[3] & 0x10 != 0
                && payload + 4 <= TS_PACKET
                && p[payload..payload + 3] == [0, 0, 1]
                && p[payload + 3] == stream_id
        })
        .map(pid_of)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

const VIDEO_STREAM_ID: u8 = 0xE0;
const AUDIO_STREAM_ID: u8 = 0xC0;

/// How far one track is behind.
#[derive(Clone, Copy, Debug)]
enum Behind {
    Absent,
    AbsentInTheFirstHalf,
    AllAtTheEnd,
}

impl Behind {
    const ALL: [Self; 3] = [Self::Absent, Self::AbsentInTheFirstHalf, Self::AllAtTheEnd];
}

fn without_audio(ts: &[u8], behind: Behind) -> Vec<u8> {
    let audio = pids_of_stream(ts, AUDIO_STREAM_ID);
    assert!(!audio.is_empty(), "the recording has audio");
    let packets = ts.len() / TS_PACKET;
    let mut kept = Vec::new();
    let mut late = Vec::new();
    for (n, packet) in ts.chunks(TS_PACKET).enumerate() {
        if !audio.contains(&pid_of(packet)) {
            kept.extend_from_slice(packet);
            continue;
        }
        match behind {
            Behind::Absent => {}
            Behind::AbsentInTheFirstHalf if n >= packets / 2 => kept.extend_from_slice(packet),
            Behind::AbsentInTheFirstHalf => {}
            Behind::AllAtTheEnd => late.extend_from_slice(packet),
        }
    }
    kept.extend(late);
    kept
}

fn ts_http_of(cap: u64, body: Vec<u8>) -> Rig {
    let mut body = Some(body);
    Rig::new(
        TS_URL,
        limited(test_harness::client::config(), SourceKind::TsHttp, cap),
        TS_CHUNK,
        Box::new(move |_| body.take().unwrap_or_default()),
    )
}

fn hls_separate_audio(cap: u64, audio_segments: usize, window: bool) -> Rig {
    let recording = recording();
    let audio_pids = pids_of_stream(&recording, AUDIO_STREAM_ID);
    let video_pids = pids_of_stream(&recording, VIDEO_STREAM_ID);
    let only = |keep: &[u16], drop: &[u16]| -> Vec<u8> {
        recording
            .chunks(TS_PACKET)
            .filter(|p| keep.contains(&pid_of(p)) || !drop.contains(&pid_of(p)))
            .flatten()
            .copied()
            .collect()
    };
    let video = only(&video_pids, &audio_pids);
    let audio = only(&audio_pids, &video_pids);
    let cut =
        |bytes: &[u8]| -> Vec<Vec<u8>> { bytes.chunks(HLS_SEGMENT).map(<[u8]>::to_vec).collect() };
    let (video, audio) = (cut(&video), cut(&audio));
    let playlist = |count: usize| {
        let mut text = String::from(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:VOD\n",
        );
        for n in 0..count {
            text.push_str(&format!("#EXTINF:5.000,\nseg{n}.ts\n"));
        }
        text.push_str("#EXT-X-ENDLIST\n");
        text.into_bytes()
    };
    let master =
        "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",\
        DEFAULT=YES,AUTOSELECT=YES,URI=\"a/index.m3u8\"\n\
        #EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"aud\"\nv/index.m3u8\n"
            .as_bytes()
            .to_vec();
    let mut config = limited(test_harness::client::config(), SourceKind::Hls, cap);
    config.auto_select_audio = true;
    if !window {
        config.max_inflight_segments = 1;
    }
    let (video_count, audio_count) = (video.len(), audio_segments.min(audio.len()));
    Rig::new(
        "http://origin.test/hls/master.m3u8",
        config,
        4 * 1024,
        Box::new(move |url| {
            let n = url
                .rsplit("/seg")
                .next()
                .and_then(|n| n.trim_end_matches(".ts").parse::<usize>().ok());
            match (n, url.contains("/a/"), url.contains("/v/")) {
                (Some(n), true, _) => audio.get(n).cloned().unwrap_or_default(),
                (Some(n), _, true) => video[n].clone(),
                (None, true, _) => playlist(audio_count),
                (None, _, true) => playlist(video_count),
                _ => master.clone(),
            }
        }),
    )
}

fn rtsp_without(version: &str, cap: u64, behind: Behind) -> Rig {
    let (sdp, frames) = rtsp_script::fixture();
    let config = crate::support::rtsp_host::quiet_config();
    let config = if version == rtsp_script::V2 {
        use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
        config.with_rtsp_version(RtspVersionPolicy::Rtsp2Only(Rtsp2Settings::preset(
            broadcast_core::Profile::Device,
        )))
    } else {
        config
    };
    let mut rig = Rig::new(
        rtsp_script::URL,
        limited(config, SourceKind::Rtsp, cap),
        2 * 1024,
        Box::new(|_| Vec::new()),
    );
    rig.rtsp = Some((version.to_string(), sdp));
    while !rig.session_plays() {
        rig.collect();
        rig.send();
    }
    let channel_of = |frame: &Vec<u8>| frame[1];
    let audio_channels: Vec<u8> = vec![2, 3];
    let half = frames.len() / 2;
    let mut media = Vec::new();
    let mut late = Vec::new();
    for (n, frame) in frames.iter().enumerate() {
        if !audio_channels.contains(&channel_of(frame)) {
            media.extend_from_slice(frame);
            continue;
        }
        match behind {
            Behind::Absent => {}
            Behind::AbsentInTheFirstHalf if n >= half => media.extend_from_slice(frame),
            Behind::AbsentInTheFirstHalf => {}
            Behind::AllAtTheEnd => late.extend_from_slice(frame),
        }
    }
    media.extend(late);
    rig.media_from = rig.sending[0].bytes.len();
    rig.sending[0].bytes.extend(media);
    rig
}

type Opener = Box<dyn Fn(u64) -> Rig>;

fn lagging_sources() -> Vec<(String, Opener)> {
    let mut sources: Vec<(String, Opener)> = Vec::new();
    for behind in Behind::ALL {
        sources.push((
            format!("TS over HTTP, audio {behind:?}"),
            Box::new(move |cap| ts_http_of(cap, without_audio(&recording(), behind))),
        ));
        for version in [V1, rtsp_script::V2] {
            sources.push((
                format!("{version}, audio {behind:?}"),
                Box::new(move |cap| rtsp_without(version, cap, behind)),
            ));
        }
    }
    for (name, segments) in [("no segment", 0), ("two segments", 2)] {
        for (window, mode) in [(false, "one request"), (true, "a window")] {
            sources.push((
                format!("HLS, separate audio with {name}, {mode}"),
                Box::new(move |cap| hls_separate_audio(cap, segments, window)),
            ));
        }
    }
    sources
}

/// One track that is behind, or has no samples for long, neither raises the unplayed bytes above
/// the limit and the units in flight nor leaves the reader paused for ever.
#[test]
fn a_track_that_is_behind_or_silent_does_not_break_the_bound_or_pause_for_ever() {
    for (name, open) in lagging_sources() {
        let mut unpaced = open(u64::MAX / 2);
        for _ in 0..PLAY_STEPS {
            unpaced.play();
        }
        let all = unpaced.samples;
        assert!(all > 0, "{name}: nothing was played");
        for cap in [20 * 1024, 64 * 1024, 128 * 1024] {
            let mut rig = open(cap);
            for _ in 0..PLAY_STEPS {
                rig.play();
            }
            let bound = usize::try_from(cap).unwrap() + rig.unit;
            eprintln!(
                "LAG,{name},{cap},{},{bound},{},{}",
                rig.peak, rig.samples, rig.paused
            );
            assert!(
                rig.peak <= bound,
                "{name}, limit {cap}: {} over {bound}",
                rig.peak
            );
            assert!(!rig.paused, "{name}, limit {cap}: paused at the end");
            assert_eq!(rig.samples, all, "{name}, limit {cap}: not read out");
        }
    }
}
