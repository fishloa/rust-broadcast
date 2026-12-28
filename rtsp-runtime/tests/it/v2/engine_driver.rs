//! One tokio driver, generic over `broadcast_net::connection::Connection`, and engines driven
//! through it: a `v2::Client` against the `v2_server` example over real TCP (and GStreamer where
//! the oracle job installs it) and RTMP's `ClientSession` and `ServerSession` through thin
//! adapters over their `handle_data`.
//!
//! The driver is the proof that the `Connection` trait of `docs/ENGINES.md` fits: nothing in it
//! knows RTSP or RTMP. It reads and writes the socket, wakes at `next_deadline`, honours
//! `PauseRead`/`ResumeRead`, writes with a timeout and closes in an orderly way after `Close`.

use core::time::Duration;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant as TokioInstant;

/// Bounds of the driver's I/O and of the tests' waits.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const HANG_GUARD: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(5);

/// The clock: a wall reading, as `broadcast_core::stage::Instant`.
fn now(epoch: TokioInstant) -> Instant {
    Instant::after_epoch(epoch.elapsed())
}

/// How the driver learns that the test is over: the test has seen enough (`stop`), or the host
/// ends the connection (`end`: the driver tells the engine with `on_closed`, delivers the events
/// that follow and stops).
#[derive(Clone)]
pub(crate) struct Done {
    stopped: Arc<AtomicBool>,
    ending: Arc<AtomicBool>,
}

impl Done {
    pub(crate) fn new() -> Self {
        Self {
            stopped: Arc::new(AtomicBool::new(false)),
            ending: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// The host says the connection ended: the engine is told, and what it reports after is
    /// delivered (the end of the connection as its last event).
    pub(crate) fn end(&self) {
        self.ending.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_done(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub(crate) fn is_ending(&self) -> bool {
        self.ending.load(Ordering::Relaxed)
    }
}

/// What the driver saw on the way, for the tests' assertions.
#[derive(Debug, Default)]
pub(crate) struct Log {
    pub(crate) written: usize,
    pub(crate) paused: bool,
    pub(crate) closed: bool,
    /// The peer ended the connection, or the read failed: `on_closed` was called.
    pub(crate) ended: bool,
}

/// Drives `engine` over `stream` until the connection has ended (the end of input, a read error, or
/// the engine's `Close`): feeding bytes with `on_data`, calling `on_closed` when the peer ended the
/// connection or the read failed, calling `on_deadline` at `next_deadline`, honouring
/// `PauseRead`/`ResumeRead`, writing every `Send` with a timeout, and closing after `Close`.
/// `tick` is called each turn with the clock so the test can issue engine-specific commands;
/// `on_event` sees every event in order. What events the engine had left are delivered after
/// `on_closed`, and the driver returns `Ok` (with `log.ended`), not an error.
pub(crate) async fn drive<C: Connection>(
    engine: &mut C,
    stream: &mut TcpStream,
    done: &Done,
    mut tick: impl FnMut(&mut C, Instant),
    mut on_event: impl FnMut(C::Event),
) -> std::io::Result<Log> {
    let epoch = TokioInstant::now();
    let start = std::time::Instant::now();
    let mut log = Log::default();
    let mut buffer = vec![0u8; 64 << 10];
    let mut reading = true;
    loop {
        assert!(start.elapsed() < HANG_GUARD, "the driver is stuck");
        if done.is_done() || log.closed || log.ended {
            return Ok(log);
        }
        let at = now(epoch);
        if done.is_ending() {
            // The host ends the connection: the engine is told, and what it reports after (the
            // end of the connection as its last event) is delivered.
            log.ended = true;
            engine.on_closed(at);
            while let Some(event) = engine.next_event() {
                on_event(event);
            }
            return Ok(log);
        }
        tick(engine, at);
        while let Some(action) = engine.poll(at) {
            match action {
                Action::Send(bytes) => {
                    tokio::time::timeout(IO_TIMEOUT, stream.write_all(bytes.as_ref()))
                        .await
                        .expect("a write in time")?;
                    log.written += bytes.as_ref().len();
                }
                Action::PauseRead => {
                    reading = false;
                    log.paused = true;
                }
                Action::ResumeRead => {
                    reading = true;
                    log.paused = false;
                }
                Action::Close => {
                    log.closed = true;
                    let _ = stream.shutdown().await;
                }
                _ => {}
            }
        }
        while let Some(event) = engine.next_event() {
            on_event(event);
        }
        if log.closed || log.ended {
            return Ok(log);
        }
        let at = now(epoch);
        let deadline = engine.next_deadline().map(|due| {
            let wait = due.saturating_duration_since(at);
            TokioInstant::now() + wait
        });
        let tick_at = TokioInstant::now() + TICK;
        let wake = deadline.map_or(tick_at, |deadline| deadline.min(tick_at));
        if reading {
            let step = tokio::select! {
                read = tokio::time::timeout_at(wake, stream.read(&mut buffer)) => Some(read),
                () = tokio::time::sleep_until(wake) => None,
            };
            match step {
                None => {}
                Some(Err(_elapsed)) => {}
                Some(Ok(Ok(0))) | Some(Ok(Err(_))) => {
                    // The connection ended: a read of zero bytes (the peer closed it), or a read
                    // error (the transport failed). The engine is told, what events it had left
                    // are delivered, and the driver stops.
                    log.ended = true;
                    engine.on_closed(now(epoch));
                    while let Some(event) = engine.next_event() {
                        on_event(event);
                    }
                    return Ok(log);
                }
                Some(Ok(Ok(count))) => {
                    engine
                        .on_data(&buffer[..count], now(epoch))
                        .map_err(|_| std::io::Error::other("the engine refused its input"))?;
                }
            }
        } else {
            tokio::time::sleep_until(wake).await;
        }
        let at = now(epoch);
        if deadline.is_some_and(|_| engine.next_deadline().is_some_and(|due| due <= at)) {
            engine.on_deadline(at);
        }
    }
}

// --- RTMP through the same driver ---------------------------------------------------------------

mod rtmp {
    use std::collections::VecDeque;

    use broadcast_core::stage::Instant;
    use broadcast_net::connection::{Action, Connection};
    use rtmp_runtime::client::{ClientEvent, ClientSession, RtmpClientConfig};
    use rtmp_runtime::ids::Timestamp;
    use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerSession};

    /// What a connection of RTMP ended with, or a packet of writes it still had to send: the
    /// events of the adapters.
    #[derive(Debug)]
    pub(super) enum Event<E> {
        Session(E),
        /// The engine said the connection is over: one reason, the last event, as the contract
        /// of `docs/ENGINES.md` asks.
        Disconnected(&'static str),
    }

    /// The RTMP client session as a `Connection` over its `handle_data`. `start` goes at build
    /// time (the first time `poll` is called hands its bytes out), a failure of `handle_data`
    /// is one `Disconnected` event.
    pub(super) struct RtmpClient {
        session: ClientSession,
        out: VecDeque<Vec<u8>>,
        events: VecDeque<Event<ClientEvent>>,
        done: bool,
        closed: bool,
        close_after_events: bool,
    }

    impl RtmpClient {
        pub(super) fn new(config: RtmpClientConfig) -> Self {
            let mut session = ClientSession::new(config);
            let hello = session.start();
            let mut out = VecDeque::new();
            out.push_back(hello);
            Self {
                session,
                out,
                events: VecDeque::new(),
                done: false,
                closed: false,
                close_after_events: false,
            }
        }

        pub(super) fn is_publishing(&self) -> bool {
            self.session.is_publishing()
        }

        /// One audio tag as it would travel in the FLV fixture (§7.2.2.4).
        pub(super) fn send_audio(&mut self, timestamp: u32, data: &[u8]) {
            let stamp = Timestamp::from_millis(timestamp);
            if let Ok(bytes) = self.session.send_audio(stamp, data) {
                self.out.push_back(bytes);
            }
        }

        pub(super) fn send_video(&mut self, timestamp: u32, data: &[u8]) {
            let stamp = Timestamp::from_millis(timestamp);
            if let Ok(bytes) = self.session.send_video(stamp, data) {
                self.out.push_back(bytes);
            }
        }

        pub(super) fn close_publish(&mut self) {
            if let Ok(bytes) = self.session.close_publish() {
                self.out.push_back(bytes);
            }
        }
    }

    impl Connection for RtmpClient {
        type Event = Event<ClientEvent>;
        type Error = std::convert::Infallible;
        type Bytes = Vec<u8>;

        fn on_data(&mut self, data: &[u8], _now: Instant) -> Result<(), Self::Error> {
            if self.done {
                return Ok(());
            }
            match self.session.handle_data(data) {
                Ok((out, events)) => {
                    if !out.is_empty() {
                        self.out.push_back(out);
                    }
                    self.events.extend(events.into_iter().map(Event::Session));
                }
                Err(_) => {
                    self.done = true;
                    self.events
                        .push_back(Event::Disconnected("rtmp session error"));
                    self.close_after_events = true;
                }
            }
            Ok(())
        }

        fn on_closed(&mut self, _now: Instant) {
            if !self.done {
                self.done = true;
                self.events
                    .push_back(Event::Disconnected("connection closed"));
            }
        }

        fn on_deadline(&mut self, _now: Instant) {}

        fn poll(&mut self, _now: Instant) -> Option<Action<Self::Bytes>> {
            if let Some(bytes) = self.out.pop_front() {
                return Some(Action::Send(bytes));
            }
            if self.close_after_events && self.events.is_empty() && !self.closed {
                self.closed = true;
                return Some(Action::Close);
            }
            None
        }

        fn next_event(&mut self) -> Option<Self::Event> {
            self.events.pop_front()
        }

        fn next_deadline(&self) -> Option<Instant> {
            None
        }
    }

    /// The RTMP server session as a `Connection` over its `handle_data`.
    pub(super) struct RtmpServer {
        session: ServerSession,
        out: VecDeque<Vec<u8>>,
        events: VecDeque<Event<ServerEvent>>,
        done: bool,
        closed: bool,
    }

    impl RtmpServer {
        pub(super) fn new(config: RtmpServerConfig) -> Self {
            Self {
                session: ServerSession::new(config),
                out: VecDeque::new(),
                events: VecDeque::new(),
                done: false,
                closed: false,
            }
        }
    }

    impl Connection for RtmpServer {
        type Event = Event<ServerEvent>;
        type Error = std::convert::Infallible;
        type Bytes = Vec<u8>;

        fn on_data(&mut self, data: &[u8], _now: Instant) -> Result<(), Self::Error> {
            if self.done {
                return Ok(());
            }
            match self.session.handle_data(data) {
                Ok((out, events)) => {
                    if !out.is_empty() {
                        self.out.push_back(out);
                    }
                    self.events.extend(events.into_iter().map(Event::Session));
                }
                Err(_) => {
                    self.done = true;
                    self.events
                        .push_back(Event::Disconnected("rtmp session error"));
                }
            }
            Ok(())
        }

        fn on_closed(&mut self, _now: Instant) {
            if !self.done {
                self.done = true;
                self.events
                    .push_back(Event::Disconnected("connection closed"));
            }
        }

        fn on_deadline(&mut self, _now: Instant) {}

        fn poll(&mut self, _now: Instant) -> Option<Action<Self::Bytes>> {
            if let Some(bytes) = self.out.pop_front() {
                return Some(Action::Send(bytes));
            }
            if self.done && self.events.is_empty() && !self.closed {
                self.closed = true;
                return Some(Action::Close);
            }
            None
        }

        fn next_event(&mut self) -> Option<Self::Event> {
            self.events.pop_front()
        }

        fn next_deadline(&self) -> Option<Instant> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use core::time::Duration;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use broadcast_core::Parse;
    use broadcast_core::stage::Instant;
    use rtsp_runtime::sdp::SdpDescription;
    use rtsp_runtime::v2::{
        AcceptRanges, Client, DescribeRequest, Event, InterleavedChannels, Interval, NptTime,
        PlayRequest, RangeFormat, RequestId, RtpProfile, Security, SessionKey, SetupRequest,
        Startup, TimeRange, TransportOffer, TransportSpec,
    };
    use rtsp_runtime::{Method, StatusCode};
    use url::Url;

    use super::{Done, drive, rtmp};
    use crate::v2::host::config;

    /// What the host does with one RTSP 2.0 client, shared between the driver's `tick` and
    /// `on_event` (they never run at once).
    #[derive(Default)]
    struct Flow {
        described: bool,
        tracks: Vec<Url>,
        session: Option<SessionKey>,
        setup_sent: bool,
        setup_done: bool,
        play_sent: bool,
        media: usize,
        answers: Vec<(RequestId, Method, StatusCode)>,
        ended: Option<&'static str>,
        /// The last event seen was `Disconnected`.
        last_is_disconnected: bool,
        /// How many `Disconnected` events were seen.
        disconnections: usize,
    }

    fn step(client: &mut Client, flow: &mut Flow, url: &Url, aggregate: &Url, now: Instant) {
        if !flow.described {
            let _ = client.describe(url, DescribeRequest::new(), now);
            flow.described = true;
            return;
        }
        if flow.session.is_none() && !flow.tracks.is_empty() {
            let Ok(session) = client.open(Startup::Sequential) else {
                return;
            };
            flow.session = Some(session);
        }
        let Some(session) = flow.session else {
            return;
        };
        if flow.setup_sent && !flow.setup_done {
            return;
        }
        if !flow.setup_sent {
            let Some(uri) = flow.tracks.first() else {
                return;
            };
            let channels = InterleavedChannels::new(0, 1).expect("channels");
            let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
            let offer = TransportOffer::new([spec]).expect("offer");
            let formats = AcceptRanges::new([RangeFormat::Npt]).expect("formats");
            if client
                .setup(session, uri, SetupRequest::new(offer, formats), now)
                .is_ok()
            {
                flow.setup_sent = true;
            }
            return;
        }
        if flow.setup_done && !flow.play_sent {
            let live = PlayRequest::new().with_range(TimeRange::Npt(Interval::From(NptTime::Now)));
            if client.play(session, aggregate, live, now).is_ok() {
                flow.play_sent = true;
            }
        }
    }

    fn observe(event: Event, flow: &mut Flow) {
        flow.last_is_disconnected = matches!(&event, Event::Disconnected(_));
        match event {
            Event::Response {
                request,
                method,
                answer,
                ..
            } => {
                flow.answers
                    .push((request, method.clone(), answer.status()));
                if method == Method::Setup {
                    flow.setup_done = true;
                }
                if method == Method::Describe
                    && answer.status() == StatusCode::Ok
                    && let Ok(text) = core::str::from_utf8(answer.body())
                    && let Ok(sdp) = SdpDescription::parse(text)
                {
                    {
                        for media in &sdp.medias {
                            let control = media
                                .attributes
                                .iter()
                                .find(|a| a.name == "control")
                                .and_then(|a| a.value.as_deref());
                            if let Some(uri) = answer.control_uri(control) {
                                flow.tracks.push(uri);
                            }
                        }
                    }
                }
            }
            Event::Media { .. } => flow.media += 1,
            Event::Disconnected(reason) => {
                flow.ended = Some(reason.name());
                flow.disconnections += 1;
            }
            _ => {}
        }
    }

    /// The one generic driver plays RTSP 2.0 against `examples/v2_server.rs` over real TCP: the
    /// SDP, SETUP, PLAY, and media frames on the interleaved channels.
    #[tokio::test]
    async fn the_driver_plays_a_v2_client_against_the_v2_server_example() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server_done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&server_done);
        let server = std::thread::spawn(move || {
            let _ = crate::v2::server_example::v2_server::serve(
                &listener,
                crate::v2::server_example::v2_server::SESSION_TIMEOUT,
                Duration::ZERO,
                || flag.load(Ordering::Relaxed),
            );
        });
        let url = Url::parse(&format!("rtsp://{address}/tone")).unwrap();
        let aggregate = url.join("/tone/").unwrap();
        let mut client = Client::new(config(url.as_str()));
        client
            .on_connected(Security::Plain, Instant::from_millis(0))
            .unwrap();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();

        let done = Done::new();
        let stop = done.clone();
        let flow = Rc::new(RefCell::new(Flow::default()));
        let driving = Rc::clone(&flow);
        let watching = Rc::clone(&flow);
        let log = tokio::time::timeout(
            Duration::from_secs(20),
            drive(
                &mut client,
                &mut stream,
                &done,
                |engine, at| step(engine, &mut driving.borrow_mut(), &url, &aggregate, at),
                |event| {
                    let mut flow = watching.borrow_mut();
                    observe(event, &mut flow);
                    if flow.media >= 5 {
                        stop.end();
                    }
                },
            ),
        )
        .await
        .expect("the driver finishes in time")
        .expect("the socket");
        assert!(log.written > 0);
        assert!(log.ended);
        let flow = flow.borrow();
        assert!(
            flow.setup_done,
            "the SETUP was answered: {:?}",
            flow.answers
        );
        assert!(flow.play_sent, "the PLAY was sent");
        assert!(flow.media >= 5, "{} media frames", flow.media);
        assert_eq!(flow.disconnections, 1, "one Disconnected");
        assert!(
            flow.last_is_disconnected,
            "the end of the connection is the last event"
        );
        assert_eq!(flow.ended, Some("connection closed"));
        server_done.store(true, Ordering::Relaxed);
        done.stop();
        server.join().unwrap();
    }

    /// The same driver against GStreamer's RTSP 2.0 server, where the oracle job has it.
    #[tokio::test]
    async fn the_driver_plays_a_v2_client_against_gstreamer() {
        let Some(python) = super::super::gstreamer::python("server.py") else {
            return;
        };
        let server = super::super::gstreamer::Server::start(&python);
        let url = server.url();
        let aggregate = url.clone();
        let mut client = Client::new(config(url.as_str()));
        client
            .on_connected(Security::Plain, Instant::from_millis(0))
            .unwrap();
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", server.port))
            .await
            .unwrap();
        let done = Done::new();
        let stop = done.clone();
        let flow = Rc::new(RefCell::new(Flow::default()));
        let driving = Rc::clone(&flow);
        let watching = Rc::clone(&flow);
        let log = tokio::time::timeout(
            Duration::from_secs(20),
            drive(
                &mut client,
                &mut stream,
                &done,
                |engine, at| step(engine, &mut driving.borrow_mut(), &url, &aggregate, at),
                |event| {
                    let mut flow = watching.borrow_mut();
                    observe(event, &mut flow);
                    if flow.media >= 5 {
                        stop.end();
                    }
                },
            ),
        )
        .await
        .expect("the driver finishes in time")
        .expect("the socket");
        assert!(log.written > 0);
        assert!(log.ended);
        let flow = flow.borrow();
        assert!(
            flow.setup_done,
            "the SETUP was answered: {:?}",
            flow.answers
        );
        assert!(flow.media >= 5, "{} media frames", flow.media);
        assert_eq!(flow.disconnections, 1, "one Disconnected");
        assert!(
            flow.last_is_disconnected,
            "the end of the connection is the last event"
        );
        done.stop();
    }

    /// The FLV fixture's tags: the bodies of its audio and video tags, in file order.
    fn fixture_tags() -> Vec<(bool, u32, Vec<u8>)> {
        let flv = test_fixtures::read("flv/av.flv");
        let header = rtmp_runtime::flv::FlvHeader::parse(&flv).expect("an FLV header");
        let mut at = header.first_tag_offset();
        let mut tags = Vec::new();
        while at < flv.len() {
            let Ok((tag, _)) = rtmp_runtime::flv::FlvTag::parse_tolerant(&flv[at..]) else {
                break;
            };
            let size = rtmp_runtime::flv::FlvTagHeader::parse(&flv[at..])
                .expect("a tag header")
                .total_len();
            match tag.tag_type {
                rtmp_runtime::flv::TagType::Audio => {
                    tags.push((false, tag.timestamp, tag.body.to_vec()));
                }
                rtmp_runtime::flv::TagType::Video => {
                    tags.push((true, tag.timestamp, tag.body.to_vec()));
                }
                _ => {}
            }
            at += size;
        }
        tags
    }

    /// RTMP's `ClientSession` and `ServerSession`, through the thin adapters over their
    /// `handle_data`, both driven by the same generic driver: the client publishes the real H.264
    /// and AAC of the fixture, the server receives them, the host ends the connection, and each
    /// side's last event is its `Disconnected`.
    #[tokio::test]
    async fn the_driver_publishes_rtmp_from_a_client_to_a_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let tags = fixture_tags();
        assert!(
            tags.iter().any(|(video, ..)| *video) && tags.iter().any(|(video, ..)| !*video),
            "the fixture has video and audio"
        );
        let mut client_config =
            rtmp_runtime::client::RtmpClientConfig::for_profile(broadcast_core::Profile::Headend);
        client_config.app = "live".to_owned();
        client_config.stream_key = "tone".to_owned();
        client_config.tc_url = Some(format!("rtmp://{address}/live"));
        let mut server_config =
            rtmp_runtime::server::RtmpServerConfig::for_profile(broadcast_core::Profile::Headend);
        server_config = server_config.with_expected_stream_key(Some("tone".to_owned()));

        let server_task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut engine = rtmp::RtmpServer::new(server_config);
            let mut received: Vec<Vec<u8>> = Vec::new();
            let mut published = false;
            let mut last_disconnected = false;
            let mut disconnections = 0;
            let log = drive(
                &mut engine,
                &mut stream,
                &Done::new(),
                |_, _| {},
                |event| {
                    last_disconnected = matches!(event, rtmp::Event::Disconnected(_));
                    if let rtmp::Event::Disconnected(reason) = &event {
                        assert!(!reason.is_empty());
                        disconnections += 1;
                    }
                    match event {
                        rtmp::Event::Session(rtmp_runtime::server::ServerEvent::Publish {
                            ..
                        }) => {
                            published = true;
                        }
                        rtmp::Event::Session(rtmp_runtime::server::ServerEvent::Media { flv }) => {
                            received.push(flv);
                        }
                        _ => {}
                    }
                },
            )
            .await
            .unwrap();
            (published, received, log, last_disconnected, disconnections)
        });

        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut engine = rtmp::RtmpClient::new(client_config);
        let done = Done::new();
        let ending = done.clone();
        let published = Rc::new(RefCell::new(false));
        let watching = Rc::clone(&published);
        let tags = Rc::new(tags);
        let feeding = Rc::clone(&tags);
        let mut last_disconnected = false;
        let mut disconnections = 0;
        let log = drive(
            &mut engine,
            &mut stream,
            &done,
            |engine, _| {
                let mut published = watching.borrow_mut();
                if !*published && engine.is_publishing() {
                    // Connect, releaseStream, FCPublish, createStream and publish are done:
                    // push the fixture's tags in order, then close the publish and ask the host
                    // to end the connection.
                    for (video, timestamp, body) in feeding.iter() {
                        if *video {
                            engine.send_video(*timestamp, body);
                        } else {
                            engine.send_audio(*timestamp, body);
                        }
                    }
                    engine.close_publish();
                    *published = true;
                    ending.end();
                }
            },
            |event| {
                last_disconnected = matches!(event, rtmp::Event::Disconnected(_));
                if let rtmp::Event::Disconnected(reason) = &event {
                    assert!(!reason.is_empty());
                    disconnections += 1;
                }
            },
        )
        .await;
        let log = match log {
            Ok(log) => log,
            Err(error) => panic!("{error}"),
        };
        assert!(log.written > 0);
        assert!(log.ended, "the host ended the connection");
        assert_eq!(disconnections, 1, "one Disconnected for the client");
        assert!(
            last_disconnected,
            "the client's last event is its Disconnected"
        );
        // The client's end closes the connection: the server sees the end of input.
        drop(stream);
        let (published, received, server_log, last_disconnected, disconnections) =
            tokio::time::timeout(Duration::from_secs(10), server_task)
                .await
                .expect("the server finishes")
                .unwrap();
        assert!(published, "the server saw the publish");
        assert!(!received.is_empty(), "the server received media");
        assert!(server_log.written > 0);
        assert!(server_log.ended, "the server saw the end of input");
        assert_eq!(disconnections, 1, "one Disconnected for the server");
        assert!(
            last_disconnected,
            "the server's last event is its Disconnected"
        );
    }
}
