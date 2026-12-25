//! GStreamer's RTSP 2.0 client against [`Server`], over TCP.
//!
//! The client is `tests/oracle/gstreamer/client.py`, found, skipped and required as the server of
//! [`super::gstreamer`] is. The host here is the smallest one that serves: one thread, a socket for
//! each connection, two streams of made-up RTP.

use core::time::Duration;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Instant as Clock;

use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    ConnectionId, DescribeAnswer, ErrorAnswer, MediaExtent, OptionsAnswer, PauseAnswer, PlayAnswer,
    Position, Rtsp2ServerTimings, Security, SeekStyle, Server, ServerAction, ServerAnswer,
    ServerConfig, ServerEvent, SessionEnd, SessionHandle, SessionState, SetupAnswer, StreamHandle,
};
use rtsp_runtime::{Method, StatusCode};
use test_fixtures::process::{KillOnDrop, scratch_dir, spawn_group};
use url::Url;

use super::bench::{from_npt, limits, npt, stored, ticket, whole};
use super::gstreamer::{HANG_GUARD, command, field, python};

const CLIENT_SCRIPT: &str = "client.py";
const WRITE_TIME: Duration = Duration::from_secs(5);
const PACKET_TIME: Duration = Duration::from_millis(20);
const PACKETS: usize = 10;
/// The payload type of each stream, in the order of the description.
const PAYLOAD_TYPES: [u8; 2] = [96, 0];
const DESCRIPTION: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=pattern\r\nt=0 0\r\na=control:*\r\n\
    m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:video\r\n\
    m=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=control:audio\r\n";

struct TcpHost {
    server: Server,
    listener: TcpListener,
    sockets: BTreeMap<ConnectionId, TcpStream>,
    accepted: u64,
    epoch: Clock,
    next_packets: Clock,
    sequence: u16,
    /// Every event but the frames of the client.
    events: Vec<ServerEvent>,
    frames: usize,
}

impl TcpHost {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = ServerConfig::new(limits(), Rtsp2ServerTimings::rfc7826()).unwrap();
        Self {
            server: Server::new(config),
            listener,
            sockets: BTreeMap::new(),
            accepted: 0,
            epoch: Clock::now(),
            next_packets: Clock::now(),
            sequence: 0,
            events: Vec::new(),
            frames: 0,
        }
    }

    fn url(&self) -> String {
        format!("rtsp://{}/pattern", self.listener.local_addr().unwrap())
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    fn answer(&self, event: &ServerEvent) -> Option<ServerAnswer> {
        let aggregate = Url::parse(&format!("{}/", self.url())).unwrap();
        let is_there = |uri: &Url| uri.as_str().starts_with(&self.url());
        Some(match event {
            ServerEvent::Options { uri, .. }
            | ServerEvent::Describe { uri, .. }
            | ServerEvent::Setup { uri, .. }
                if !is_there(uri) =>
            {
                ErrorAnswer::new(StatusCode::NotFound).unwrap().into()
            }
            ServerEvent::Options { .. } => OptionsAnswer::new().into(),
            ServerEvent::Describe { .. } => DescribeAnswer::new("application/sdp", DESCRIPTION)
                .unwrap()
                .with_content_base(aggregate)
                .into(),
            ServerEvent::Setup { offers, .. } => {
                let transport = offers[0].clone();
                SetupAnswer::new(transport, npt(), stored(), MediaExtent::Unchanged)
                    .unwrap()
                    .with_aggregate(aggregate)
                    .into()
            }
            ServerEvent::Play { .. } => {
                PlayAnswer::new(from_npt(0), SeekStyle::Rap, MediaExtent::Unchanged)
                    .unwrap()
                    .into()
            }
            ServerEvent::PlayRefused { .. } => Position::new(from_npt(0), whole()).unwrap().into(),
            ServerEvent::Pause { .. } => PauseAnswer::new(from_npt(1), MediaExtent::Unchanged)
                .unwrap()
                .into(),
            _ => return None,
        })
    }

    fn playing(&self) -> Vec<StreamHandle> {
        let is_playing =
            |session: &SessionHandle| self.server.state(*session) == Some(SessionState::Play);
        let sessions = self.server.sessions().filter(is_playing);
        let streams = sessions.flat_map(|session| self.server.streams(session));
        streams.map(|(stream, _)| stream).collect()
    }

    fn send_media(&mut self) {
        if Clock::now() < self.next_packets {
            return;
        }
        self.next_packets = Clock::now() + PACKET_TIME;
        self.sequence = self.sequence.wrapping_add(1);
        for stream in self.playing() {
            let number = usize::from(self.channel_of(stream) / 2);
            let mut packet = vec![0x80, PAYLOAD_TYPES[number]];
            packet.extend_from_slice(&self.sequence.to_be_bytes());
            let ticks = u32::from(self.sequence) * [1800, 160][number];
            packet.extend_from_slice(&ticks.to_be_bytes());
            packet.extend_from_slice(&(0x5000 + number as u32).to_be_bytes());
            packet.extend_from_slice(&[0x55; 160]);
            self.server.send_rtp(stream, &packet).unwrap();
        }
    }

    /// The video was set up on the first channel.
    fn channel_of(&self, stream: StreamHandle) -> u8 {
        match self.server.transport(stream).unwrap().route() {
            rtsp_runtime::v2::Route::Interleaved(channels) => channels.rtp(),
            other => panic!("{other:?}"),
        }
    }

    fn step(&mut self) {
        let now = self.now();
        if let Ok((socket, peer)) = self.listener.accept() {
            socket.set_nonblocking(false).unwrap();
            let pause = Duration::from_millis(2);
            socket.set_read_timeout(Some(pause)).unwrap();
            socket.set_write_timeout(Some(WRITE_TIME)).unwrap();
            let id = ConnectionId::new(self.accepted);
            self.accepted += 1;
            self.server
                .on_accept(id, peer, Security::Plain, now)
                .unwrap();
            self.sockets.insert(id, socket);
        }
        let mut buffer = [0; 4096];
        let mut gone = Vec::new();
        for (id, socket) in &mut self.sockets {
            match socket.read(&mut buffer) {
                Ok(0) => gone.push(*id),
                Ok(count) => self.server.on_data(*id, &buffer[..count], now).unwrap(),
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => gone.push(*id),
            }
        }
        for id in gone {
            self.sockets.remove(&id);
            self.server.on_closed(id, now).unwrap();
        }
        if self.server.next_deadline().is_some_and(|due| due <= now) {
            self.server.on_deadline(now);
        }
        while let Some(event) = self.server.next_event() {
            if let Some(answer) = self.answer(&event) {
                self.server
                    .respond(ticket(&event).unwrap(), answer, now)
                    .unwrap();
            }
            match event {
                ServerEvent::Media { stream, .. } => {
                    assert!(stream.is_some(), "a frame on a channel nobody has");
                    self.frames += 1;
                }
                event => self.events.push(event),
            }
        }
        self.send_media();
        while let Some(action) = self.server.poll() {
            match action {
                ServerAction::Write {
                    connection, bytes, ..
                } => {
                    if let Some(socket) = self.sockets.get_mut(&connection) {
                        // The client may close before it has read everything.
                        let _ = socket.write_all(&bytes);
                    }
                }
                ServerAction::Close(connection) => {
                    self.sockets.remove(&connection);
                }
                _ => {}
            }
        }
    }
}

struct Client {
    process: KillOnDrop,
    lines: mpsc::Receiver<String>,
    packets: [Vec<u8>; 2],
    said: Vec<String>,
}

impl Client {
    fn collect(&mut self) {
        for line in self.lines.try_iter() {
            assert_eq!(field(&line, "error"), None, "{line}");
            match (field(&line, "stream"), field(&line, "payload_type")) {
                (Some(stream), Some(payload_type)) => {
                    let stream: usize = stream.parse().unwrap();
                    self.packets[stream].push(payload_type.parse().unwrap());
                }
                _ => self.said.push(line),
            }
        }
    }

    fn command(&mut self, word: &str) {
        let stdin = self.process.0.stdin.as_mut().unwrap();
        writeln!(stdin, "{word}").unwrap();
    }
}

fn run_until(
    host: &mut TcpHost,
    client: &mut Client,
    what: &str,
    mut done: impl FnMut(&TcpHost, &Client) -> bool,
) {
    let start = Clock::now();
    while !done(host, client) {
        assert!(
            start.elapsed() < HANG_GUARD,
            "waiting for {what}: {:?} {:?}",
            host.events,
            client.said
        );
        host.step();
        client.collect();
    }
}

#[test]
fn two_streams_play_pause_and_play_again() {
    let Some(python) = python(CLIENT_SCRIPT) else {
        return;
    };
    let mut host = TcpHost::new();
    let scratch = scratch_dir("gstreamer-client");
    let mut process = spawn_group(
        command(&python, CLIENT_SCRIPT, &scratch)
            .arg(host.url())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .expect("the client starts");
    let stdout = process.0.stdout.take().unwrap();
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    let mut client = Client {
        process,
        lines,
        packets: [Vec::new(), Vec::new()],
        said: Vec::new(),
    };

    let have_packets = |client: &Client| client.packets.iter().all(|got| got.len() >= PACKETS);
    run_until(
        &mut host,
        &mut client,
        "RTP of both streams",
        |_, client| have_packets(client),
    );
    for (got, wanted) in client.packets.iter().zip(PAYLOAD_TYPES) {
        assert!(got.iter().all(|kind| *kind == wanted), "{got:?}");
    }
    let sessions: Vec<_> = host.server.sessions().collect();
    let [session] = sessions[..] else {
        panic!("{sessions:?}")
    };
    assert_eq!(host.server.state(session), Some(SessionState::Play));
    assert_eq!(host.server.streams(session).len(), 2);

    client.command("pause");
    run_until(&mut host, &mut client, "the pause", |host, _| {
        host.server.state(session) == Some(SessionState::Ready)
    });
    client.command("play");
    run_until(&mut host, &mut client, "playback again", |host, _| {
        host.server.state(session) == Some(SessionState::Play)
    });

    drop(client.process.0.stdin.take());
    let ended = |host: &TcpHost| {
        host.events.iter().any(|event| {
            matches!(event, ServerEvent::SessionEnded { session: gone, reason, .. }
                if *gone == session && *reason == SessionEnd::TornDown)
        })
    };
    run_until(&mut host, &mut client, "the TEARDOWN", |host, _| {
        ended(host)
    });
    assert_eq!(host.server.sessions().count(), 0);

    // Whatever this version of the client sends besides, nothing of it is a mistake to the server. A
    // method the server does not have is another matter.
    let refused: Vec<_> = host
        .events
        .iter()
        .filter_map(|event| match event {
            ServerEvent::Refused { method, status, .. } => Some((method.clone(), *status)),
            _ => None,
        })
        .filter(|(method, status)| {
            !matches!(method, Some(Method::Extension(_))) || *status != StatusCode::NotImplemented
        })
        .collect();
    assert_eq!(refused, []);
}
