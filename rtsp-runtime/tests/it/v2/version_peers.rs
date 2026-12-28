//! The version probe against real servers: GStreamer (RTSP 2.0), mediamtx (RTSP 1.0 only) and this
//! crate's own 1.0 server behind the router.
//!
//! GStreamer needs `RUST_BROADCAST_GST_PYTHON` (see `gstreamer.rs`), mediamtx and ffmpeg need to be on
//! `PATH`; without them the tests skip, and fail under `REQUIRE_GSTREAMER`, `REQUIRE_MEDIAMTX_E2E` or
//! `REQUIRE_EXTERNAL_TOOLS`.

use core::time::Duration;
use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant as Clock;

use broadcast_core::stage::Instant;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    Action, Client, Event, Interval, NoAnswerReason, NptTime, PlayRequest, Probe, ProbeAction,
    ProbeConfig, ProbeEvent, ProbeOutcome, RtspVersion, Security, Startup, TimeRange, V1Cause,
};
use rtsp_runtime::{
    ClientEvent, ClientSession, Method, PlayPlan, RtspClientConfig, RtspLimits, StatusCode,
};
use test_fixtures::process::{KillOnDrop, free_tcp_port, output_bounded, spawn_group};
use url::Url;

use super::gstreamer::{HANG_GUARD, Server as Gst, python};
use super::host::{config, interleaved, limits, uri};
use super::router_example::v2_router;

const TIMEOUT: Duration = Duration::from_secs(5);
const PACKETS: usize = 3;
const TICK: Duration = Duration::from_millis(20);

struct Wire {
    stream: TcpStream,
    epoch: Clock,
}

impl Wire {
    fn dial(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(TICK)).unwrap();
        Self {
            stream,
            epoch: Clock::now(),
        }
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    /// What arrived, nothing when nothing did yet, `None` when the connection ended.
    fn read(&mut self) -> Option<Vec<u8>> {
        let mut buffer = [0; 64 << 10];
        match self.stream.read(&mut buffer) {
            Ok(0) => None,
            Ok(count) => Some(buffer[..count].to_vec()),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Some(Vec::new())
            }
            Err(_) => None,
        }
    }

    fn probe(&mut self, resource: &Url) -> ProbeOutcome {
        let config = ProbeConfig::new(
            config(resource.as_str()),
            resource.clone(),
            Security::Plain,
            limits().transport,
        );
        let mut probe = Probe::new(config, TIMEOUT, self.now()).unwrap();
        loop {
            while let Some(action) = probe.poll(self.now()) {
                if let ProbeAction::Send(bytes) = action {
                    self.stream.write_all(&bytes).unwrap();
                }
            }
            if let Some(ProbeEvent::Outcome(outcome)) = probe.next_event() {
                return *outcome;
            }
            match self.read() {
                Some(bytes) if bytes.is_empty() => {}
                Some(bytes) => probe.on_data(&bytes, self.now()).unwrap(),
                None => probe.on_closed(self.now()),
            }
            if probe.next_deadline().is_some_and(|due| due <= self.now()) {
                probe.on_deadline(self.now());
            }
        }
    }

    /// Plays two streams as RTSP 2.0 on the connection the probe was made on.
    fn play_2(&mut self, mut client: Client, url: &Url, first: Vec<Event>) -> usize {
        let started = Clock::now();
        let mut media = 0;
        let mut play = false;
        let describe = client
            .describe(url, Default::default(), self.now())
            .unwrap();
        let session = client.open(Startup::Pipelined).unwrap();
        let mut pending = first;
        loop {
            assert!(started.elapsed() < HANG_GUARD, "the RTSP 2.0 session plays");
            let now = self.now();
            while let Some(action) = client.poll(now) {
                let Action::Send(bytes) = action else {
                    panic!("{action:?}");
                };
                self.stream.write_all(&bytes).unwrap();
            }
            match self.read() {
                Some(bytes) if !bytes.is_empty() => {
                    client.on_data(&bytes, self.now()).unwrap();
                }
                Some(_) => {}
                None => panic!("the server closed the connection"),
            }
            if client.next_deadline().is_some_and(|due| due <= self.now()) {
                client.on_deadline(self.now());
            }
            while let Some(event) = pending.pop().or_else(|| client.next_event()) {
                match event {
                    Event::Response {
                        request, answer, ..
                    } if request == describe => {
                        assert_eq!(answer.status(), StatusCode::Ok);
                        let body = core::str::from_utf8(answer.body()).unwrap();
                        let sdp = SdpDescription::parse(body).unwrap();
                        let control = |attributes: &[broadcast_common::sdp::SdpAttribute]| {
                            let found = attributes.iter().find(|a| a.name == "control").unwrap();
                            answer.control_uri(found.value.as_deref()).unwrap()
                        };
                        let aggregate = control(&sdp.attributes);
                        for (index, media) in sdp.medias.iter().enumerate() {
                            let stream = control(&media.attributes);
                            let channel = u8::try_from(index * 2).unwrap();
                            let now = self.now();
                            client
                                .setup(session, &stream, interleaved(channel), now)
                                .unwrap();
                        }
                        let live = PlayRequest::new()
                            .with_range(TimeRange::Npt(Interval::From(NptTime::Now)));
                        let now = self.now();
                        client.play(session, &aggregate, live, now).unwrap();
                        play = true;
                    }
                    Event::Media { .. } if play => media += 1,
                    _ => {}
                }
            }
            if media >= PACKETS {
                return media;
            }
        }
    }

    /// Plays as RTSP 1.0: CSeq from `cseq`, and `leftover` read before the socket is.
    fn play_1(&mut self, url: &Url, cseq: u32, leftover: &[u8]) -> usize {
        let started = Clock::now();
        let config =
            RtspClientConfig::new(RtspLimits::for_profile(broadcast_core::Profile::Device))
                .with_initial_cseq(cseq);
        let mut client = ClientSession::new(config).unwrap();
        let mut plan: Option<PlayPlan> = None;
        let mut setups = 0;
        let mut media = 0;
        let first = client.describe(url.as_str()).unwrap();
        self.stream.write_all(&first).unwrap();
        let mut input = leftover.to_vec();
        loop {
            assert!(started.elapsed() < HANG_GUARD, "the RTSP 1.0 session plays");
            if input.is_empty() {
                input = self.read().expect("the server keeps the connection");
            }
            let bytes = std::mem::take(&mut input);
            for event in client.handle_data_strict(&bytes).unwrap() {
                match event {
                    ClientEvent::Response {
                        method,
                        status,
                        body: answer,
                        ..
                    } => {
                        assert_eq!(status, StatusCode::Ok, "{method}");
                        let request = match method {
                            Method::Describe => {
                                let body = String::from_utf8(answer).unwrap();
                                plan = Some(
                                    PlayPlan::from_describe(url, None, None, &body, 0, 8).unwrap(),
                                );
                                let setup = plan.as_ref().unwrap().setups()[0].clone();
                                client.setup(&setup.control, &setup.transport).unwrap()
                            }
                            Method::Setup => {
                                let negotiated = client.take_negotiated_transport();
                                let plan = plan.as_mut().unwrap();
                                plan.accept_setup(setups, negotiated.as_ref()).unwrap();
                                setups += 1;
                                match plan.setups().get(setups).cloned() {
                                    Some(next) => {
                                        client.setup(&next.control, &next.transport).unwrap()
                                    }
                                    None => client.play(plan.play_uri()).unwrap(),
                                }
                            }
                            _ => continue,
                        };
                        self.stream.write_all(&request).unwrap();
                    }
                    ClientEvent::MediaData { .. } => media += 1,
                    _ => {}
                }
            }
            if media >= PACKETS {
                return media;
            }
        }
    }
}

#[test]
fn gstreamer_answers_in_rtsp_2_0_and_the_same_connection_plays() {
    let Some(python) = python("server.py") else {
        return;
    };
    let server = Gst::start(&python);
    let mut wire = Wire::dial(server.port);
    let url = server.url();
    let ProbeOutcome::V2 {
        client,
        options,
        events,
        ..
    } = wire.probe(&url)
    else {
        panic!("GStreamer speaks RTSP 2.0");
    };
    assert_eq!(options.status(), StatusCode::Ok);
    assert!(wire.play_2(*client, &url, events) >= PACKETS);
}

struct OwnServer {
    port: u16,
    is_done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl OwnServer {
    fn start(accept: rtsp_runtime::v2::AcceptVersions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let is_done = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&is_done);
        let thread = std::thread::spawn(move || {
            v2_router::serve(&listener, accept, || done.load(Ordering::Relaxed)).unwrap();
        });
        Self {
            port,
            is_done,
            thread: Some(thread),
        }
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        self.is_done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn a_1_0_server_is_v1_and_the_same_connection_plays_in_rtsp_1_0() {
    let server = OwnServer::start(rtsp_runtime::v2::AcceptVersions::only(RtspVersion::V1));
    let mut wire = Wire::dial(server.port);
    let url = uri(&format!("rtsp://127.0.0.1:{}/tone", server.port));
    let ProbeOutcome::V1 {
        cause,
        next_cseq,
        leftover,
        ..
    } = wire.probe(&url)
    else {
        panic!("a server of RTSP 1.0 only");
    };
    assert_eq!(cause, V1Cause::VersionNotSupported);
    assert!(wire.play_1(&url, next_cseq, &leftover) >= PACKETS);
}

#[test]
fn a_router_of_both_versions_is_v2_and_the_same_connection_plays() {
    let server = OwnServer::start(rtsp_runtime::v2::AcceptVersions::both());
    let mut wire = Wire::dial(server.port);
    let url = uri(&format!("rtsp://127.0.0.1:{}/tone", server.port));
    let ProbeOutcome::V2 { client, events, .. } = wire.probe(&url) else {
        panic!("a router of both versions");
    };
    assert!(wire.play_2(*client, &url, events) >= PACKETS);
}

fn mediamtx() -> Option<(OsString, OsString)> {
    let found = |name: &str| test_fixtures::process::tool_path(name).map(OsString::from);
    let both = found("mediamtx")
        .zip(found("ffmpeg"))
        .ok_or_else(|| "mediamtx and ffmpeg must both be on PATH".to_owned());
    let (mediamtx, ffmpeg) = match both {
        Ok(both) => both,
        Err(reason) => {
            test_fixtures::process::require_capability(Err(reason), "REQUIRE_MEDIAMTX_E2E")?;
            return None;
        }
    };
    Some((mediamtx, ffmpeg))
}

#[test]
fn mediamtx_gives_no_answer_and_rtsp_1_0_plays_on_a_new_connection() {
    let Some((mediamtx, ffmpeg)) = mediamtx() else {
        return;
    };
    let dir = test_fixtures::process::scratch_dir("probe-mediamtx");
    let port = free_tcp_port();
    let config = dir.join("mediamtx.yml");
    std::fs::write(
        &config,
        format!(
            "logLevel: error\n\
             api: no\nmetrics: no\npprof: no\nplayback: no\nrtmp: no\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\n\
             rtspTransports: [tcp]\nrtspEncryption: \"no\"\n\
             rtspAddress: 127.0.0.1:{port}\n\
             paths:\n  all_others:\n"
        ),
    )
    .unwrap();
    let quiet = |command: &mut Command| {
        command
            .current_dir(&*dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    };
    let mut server = Command::new(mediamtx);
    server.arg(&config);
    quiet(&mut server);
    let _server: KillOnDrop = spawn_group(&mut server).unwrap();
    let started = Clock::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < HANG_GUARD, "mediamtx listens");
        std::thread::sleep(TICK);
    }
    let url = uri(&format!("rtsp://127.0.0.1:{port}/live"));
    let source = dir.join("source.mkv");
    let mut encode = Command::new(&ffmpeg);
    encode
        .args(["-v", "error", "-y", "-stream_loop", "12", "-i"])
        .arg(test_fixtures::path("ts/h264-aac.ts"))
        .args([
            "-t", "30", "-c:v", "copy", "-c:a", "aac", "-b:a", "128k", "-f", "matroska",
        ])
        .arg(&source);
    let encoded = output_bounded(&mut encode, Duration::from_secs(60)).unwrap();
    assert!(encoded.status.success(), "ffmpeg builds the source");
    let mut publisher = Command::new(ffmpeg);
    publisher
        .args(["-v", "error", "-re", "-i"])
        .arg(&source)
        .args(["-c", "copy", "-f", "rtsp", "-rtsp_transport", "tcp"])
        .arg(url.as_str());
    quiet(&mut publisher);
    let _publisher: KillOnDrop = spawn_group(&mut publisher).unwrap();
    std::thread::sleep(Duration::from_secs(4));

    let asked = Clock::now();
    let outcome = Wire::dial(port).probe(&url);
    let ProbeOutcome::NoAnswer(reason) = outcome else {
        panic!("mediamtx does not answer RTSP 2.0: {outcome:?}");
    };
    assert_eq!(reason, NoAnswerReason::Closed, "mediamtx closes at once");
    assert!(
        asked.elapsed() < TIMEOUT,
        "the probe did not wait for its timeout"
    );
    assert!(Wire::dial(port).play_1(&url, 1, &[]) >= PACKETS);
}

/// The RTSP 1.0 PLAY of `play_1` with a `Range` header on the PLAY request
/// (RFC 2326 §10.5, §12.29): plays with `range` and returns the `Range`
/// header the server answered with, if any.
fn play_1_with_range(wire: &mut Wire, url: &Url, range: rtsp_runtime::Range) -> Option<String> {
    let started = Clock::now();
    let config = RtspClientConfig::new(RtspLimits::for_profile(broadcast_core::Profile::Device));
    let mut client = ClientSession::new(config).unwrap();
    let mut plan: Option<PlayPlan> = None;
    let mut setups = 0;
    let mut media = 0;
    let first = client.describe(url.as_str()).unwrap();
    wire.stream.write_all(&first).unwrap();
    let mut input = Vec::new();
    loop {
        assert!(started.elapsed() < HANG_GUARD, "the RTSP 1.0 session plays");
        if input.is_empty() {
            input = wire.read().expect("the server keeps the connection");
        }
        let bytes = std::mem::take(&mut input);
        for event in client.handle_data_strict(&bytes).unwrap() {
            match event {
                ClientEvent::Response {
                    method,
                    status,
                    body: answer,
                    ..
                } => {
                    assert_eq!(status, StatusCode::Ok, "{method}");
                    let request = match method {
                        Method::Describe => {
                            let body = String::from_utf8(answer).unwrap();
                            plan = Some(
                                PlayPlan::from_describe(url, None, None, &body, 0, 8).unwrap(),
                            );
                            let setup = plan.as_ref().unwrap().setups()[0].clone();
                            client.setup(&setup.control, &setup.transport).unwrap()
                        }
                        Method::Setup => {
                            let negotiated = client.take_negotiated_transport();
                            let plan = plan.as_mut().unwrap();
                            plan.accept_setup(setups, negotiated.as_ref()).unwrap();
                            setups += 1;
                            match plan.setups().get(setups).cloned() {
                                Some(next) => client.setup(&next.control, &next.transport).unwrap(),
                                None => {
                                    let req =
                                        client.play_with_range(plan.play_uri(), &range).unwrap();
                                    assert!(
                                        String::from_utf8_lossy(&req).contains("Range: npt=0-\r\n"),
                                        "the PLAY carries the Range: {:?}",
                                        String::from_utf8_lossy(&req)
                                    );
                                    req
                                }
                            }
                        }
                        _ => continue,
                    };
                    wire.stream.write_all(&request).unwrap();
                }
                ClientEvent::MediaData { .. } => media += 1,
                _ => {}
            }
        }
        if media >= PACKETS {
            return client.range().map(ToString::to_string);
        }
    }
}

#[test]
fn mediamtx_plays_a_range() {
    let Some((mediamtx, ffmpeg)) = mediamtx() else {
        return;
    };
    let dir = test_fixtures::process::scratch_dir("range-mediamtx");
    let port = free_tcp_port();
    let config = dir.join("mediamtx.yml");
    std::fs::write(
        &config,
        format!(
            "logLevel: error\n\
             api: no\nmetrics: no\npprof: no\nplayback: no\nrtmp: no\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\n\
             rtspTransports: [tcp]\nrtspEncryption: \"no\"\n\
             rtspAddress: 127.0.0.1:{port}\n\
             paths:\n  all_others:\n"
        ),
    )
    .unwrap();
    let quiet = |command: &mut Command| {
        command
            .current_dir(&*dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    };
    let mut server = Command::new(mediamtx);
    server.arg(&config);
    quiet(&mut server);
    let _server: KillOnDrop = spawn_group(&mut server).unwrap();
    let started = Clock::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < HANG_GUARD, "mediamtx listens");
        std::thread::sleep(TICK);
    }
    let url = uri(&format!("rtsp://127.0.0.1:{port}/live"));
    let source = dir.join("source.mkv");
    let mut encode = Command::new(&ffmpeg);
    encode
        .args(["-v", "error", "-y", "-stream_loop", "12", "-i"])
        .arg(test_fixtures::path("ts/h264-aac.ts"))
        .args([
            "-t", "30", "-c:v", "copy", "-c:a", "aac", "-b:a", "128k", "-f", "matroska",
        ])
        .arg(&source);
    let encoded = output_bounded(&mut encode, Duration::from_secs(60)).unwrap();
    assert!(encoded.status.success(), "ffmpeg builds the source");
    let mut publisher = Command::new(ffmpeg);
    publisher
        .args(["-v", "error", "-re", "-i"])
        .arg(&source)
        .args(["-c", "copy", "-f", "rtsp", "-rtsp_transport", "tcp"])
        .arg(url.as_str());
    quiet(&mut publisher);
    let _publisher: KillOnDrop = spawn_group(&mut publisher).unwrap();
    std::thread::sleep(Duration::from_secs(4));

    let mut wire = Wire::dial(port);
    let range: rtsp_runtime::Range = "npt=0-".parse().expect("npt range");
    let answered = play_1_with_range(&mut wire, &url, range);
    eprintln!("MEDIAMTX-RANGE answered={answered:?}");
    if let Some(answer) = answered {
        assert_eq!(answer, "npt=0-", "the answer repeats the range played");
    }
}
