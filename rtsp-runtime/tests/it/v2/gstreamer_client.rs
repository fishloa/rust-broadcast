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
    ConnectionId, ConnectionRedirect, DeltaSeconds, DescribeAnswer, ErrorAnswer, MediaExtent,
    OptionsAnswer, PauseAnswer, PlayAnswer, Position, Rtsp2ServerTimings, Security, SeekStyle,
    Server, ServerAction, ServerAnswer, ServerConfig, ServerEvent, SessionEnd, SessionHandle,
    SessionState, SetupAnswer, StreamHandle,
};
use rtsp_runtime::{Method, StatusCode};
use test_fixtures::process::{KillOnDrop, scratch_dir, spawn_group};
use url::Url;

use super::bench::{from_npt, limits, npt, stored, ticket, whole};
use super::gstreamer::{HANG_GUARD, command, field, python};
use super::server_asks::{at_once, elsewhere, updated};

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
        Self::with_timeout(60)
    }

    /// Sessions last `seconds` without a sign of life.
    fn with_timeout(seconds: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = ServerConfig::new(limits(), Rtsp2ServerTimings::rfc7826()).unwrap();
        let timeout = DeltaSeconds::new(seconds).unwrap();
        let mut server = Server::new(config.with_session_timeout(timeout).unwrap());
        server.set_wall_clock(jiff::Timestamp::now(), Instant::after_epoch(Duration::ZERO));
        Self {
            server,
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
                    // RTCP that crossed the end of its session has no owner any more.
                    let is_over = self.server.sessions().next().is_none();
                    assert!(
                        stream.is_some() || is_over,
                        "a frame on a channel nobody has"
                    );
                    self.frames += 1;
                }
                event => self.events.push(event),
            }
        }
        self.send_media();
        while let Some(action) = self.server.poll(self.now()) {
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
    errors: Vec<String>,
    _scratch: test_fixtures::process::Scratch,
}

impl Client {
    fn collect(&mut self) {
        for line in self.lines.try_iter() {
            if field(&line, "error").is_some() {
                self.errors.push(line);
                continue;
            }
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

/// The client, playing both streams of `host`. `None` when there is no GStreamer.
fn play(host: &mut TcpHost, scratch: &str) -> Option<Client> {
    let python = python(CLIENT_SCRIPT)?;
    let scratch = scratch_dir(scratch);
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
        errors: Vec::new(),
        _scratch: scratch,
    };
    let have_packets = |client: &Client| client.packets.iter().all(|got| got.len() >= PACKETS);
    run_until(host, &mut client, "RTP of both streams", |_, client| {
        have_packets(client)
    });
    Some(client)
}

#[test]
fn two_streams_play_pause_and_play_again() {
    let mut host = TcpHost::new();
    let Some(mut client) = play(&mut host, "gstreamer-client") else {
        return;
    };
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

/// The time a session lasts in the tests below, in seconds.
const TIMEOUT: u64 = 3;

fn run_for(host: &mut TcpHost, client: &mut Client, time: Duration) {
    let start = Clock::now();
    run_until(host, client, "time to pass", |_, _| start.elapsed() >= time);
}

fn only_session(host: &TcpHost) -> SessionHandle {
    let sessions: Vec<_> = host.server.sessions().collect();
    let [session] = sessions[..] else {
        panic!("{sessions:?}")
    };
    session
}

/// While it plays it shows that it is there, by RTCP and by SET_PARAMETER. While it is paused GStreamer
/// 1.28.10 says nothing at all, so its session ends at the timeout, and not before.
#[test]
fn it_plays_past_the_session_timeout_and_is_not_heard_while_paused() {
    let mut host = TcpHost::with_timeout(TIMEOUT);
    let Some(mut client) = play(&mut host, "gstreamer-timeout") else {
        return;
    };
    let session = only_session(&host);
    let heard = host.server.last_heard(session);
    let (packets, frames) = (host.sequence, host.frames);
    let some = Duration::from_secs(3 * TIMEOUT + 1);
    run_for(&mut host, &mut client, some);
    assert_eq!(host.server.state(session), Some(SessionState::Play));
    assert!(host.sequence > packets + 100, "the media goes on");
    assert!(
        host.frames > frames,
        "RTCP comes on the channel that it is for"
    );
    let silent = |host: &TcpHost, heard: Option<Instant>| {
        host.now().saturating_duration_since(heard.unwrap())
    };
    assert!(silent(&host, heard) > some);
    let last = host.server.last_heard(session);
    assert!(
        silent(&host, last) < Duration::from_secs(TIMEOUT),
        "by itself"
    );

    client.command("pause");
    run_until(&mut host, &mut client, "the pause", |host, _| {
        host.server.state(session) == Some(SessionState::Ready)
    });
    let last = host.server.last_heard(session);
    run_until(&mut host, &mut client, "the end", |host, _| {
        host.server.last_heard(session) != last
    });
    if host.server.state(session).is_some() {
        println!("this version of the client is heard while it is paused");
        return;
    }
    assert!(silent(&host, last) >= Duration::from_secs(TIMEOUT));
    let end = host.events.iter().find_map(|event| match event {
        ServerEvent::SessionEnded { reason, .. } => Some(*reason),
        _ => None,
    });
    assert_eq!(end, Some(SessionEnd::TimedOut));
}

/// GStreamer 1.28.10 answers whatever the server asks with `RTSP/1.0 200 OK`, and does nothing of it
/// (the record is in the design, section 7). So this shows that the requests do not disturb it, that
/// the server takes the answers, and that a session ends although its client goes on.
#[test]
fn it_says_yes_to_every_request_of_the_server() {
    let there = || elsewhere(at_once());
    for which in [
        "PLAY_NOTIFY",
        "REDIRECT",
        "TEARDOWN",
        "REDIRECT *",
        "TEARDOWN *",
    ] {
        let mut host = TcpHost::with_timeout(TIMEOUT);
        let Some(mut client) = play(&mut host, "gstreamer-asked") else {
            return;
        };
        let session = only_session(&host);
        let connection = host.server.connection(session).unwrap();
        host.events.clear();
        let now = host.now();
        let server = &mut host.server;
        let sent = match which {
            "PLAY_NOTIFY" => server.notify(session, &updated(), now),
            "REDIRECT" => server.redirect(session, &there(), now),
            "TEARDOWN" => server.terminate(session, &at_once(), now),
            "REDIRECT *" => {
                let redirect = ConnectionRedirect::new(at_once());
                server.redirect_connection(connection, &redirect, now)
            }
            _ => server.terminate_connection(connection, &at_once(), now),
        };
        let sent = sent.unwrap();
        run_until(&mut host, &mut client, "the answer", |host, _| {
            host.events.iter().any(|event| {
                matches!(event, ServerEvent::Answered { request, status: StatusCode::Ok, .. }
                    if *request == sent)
            })
        });
        let is_over = which != "PLAY_NOTIFY";
        assert_eq!(
            host.server.sessions().count(),
            usize::from(!is_over),
            "{which}"
        );
        if !is_over {
            run_for(&mut host, &mut client, Duration::from_secs(TIMEOUT + 1));
            assert_eq!(host.server.state(session), Some(SessionState::Play));
        }
    }
}
