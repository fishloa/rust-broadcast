//! `v2::Client` against GStreamer's RTSP server, the one independent RTSP 2.0 peer that was found.
//!
//! The server is `tests/oracle/gstreamer/server.py`, run by the Python that
//! `RUST_BROADCAST_GST_PYTHON` names, else `python3`. It needs GStreamer's Python bindings: on macOS
//! the wheels `gstreamer_libs`, `gstreamer_plugins` and `gstreamer_python`, on Linux the packages the
//! `oracles` job of `ci.yml` installs. Without them the tests skip, and fail under
//! `REQUIRE_GSTREAMER` or `REQUIRE_EXTERNAL_TOOLS`.
//!
//! No RTCP is ever sent. That alone proves nothing while the session plays: this server does not end a
//! session whose media it sends inside the connection, sign of life or not. It does end a paused one,
//! so the session is held paused for several timeouts too, and a control shows that it would end.

use core::time::Duration;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Instant as Clock;

use broadcast_core::stage::Instant;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    Action, Answer, Client, Disconnect, Event, Interval, NptTime, PlayRequest, RequestId, Security,
    SessionEnd, SessionKey, SessionState, Startup, TimeRange,
};
use rtsp_runtime::{Method, StatusCode};
use test_fixtures::process::{
    KillOnDrop, Scratch, output_bounded, require_capability, scratch_dir, spawn_group, tool,
};
use url::Url;

use super::host::{config, interleaved, uri};

const REQUIRE: &str = "REQUIRE_GSTREAMER";
const PYTHON_ENV: &str = "RUST_BROADCAST_GST_PYTHON";
pub const HANG_GUARD: Duration = Duration::from_secs(30);
const SESSION_TIMEOUT: Duration = Duration::from_secs(2);
/// Several timeouts, so that several keep-alives are needed.
const HOLD: Duration = Duration::from_secs(7);
const FRAMES: usize = 5;

const SERVER_SCRIPT: &str = "server.py";

pub fn command(python: &OsString, script: &str, scratch: &Scratch) -> Command {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/gstreamer");
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg(scripts.join(script))
        .env("GST_REGISTRY", scratch.join("registry.bin"));
    command
}

/// The Python that can run `script`.
pub fn python(script: &str) -> Option<OsString> {
    let python = match std::env::var_os(PYTHON_ENV) {
        Some(_) => tool("gst-python"),
        None => tool("python3"),
    };
    let scratch = scratch_dir("gstreamer-probe");
    let probe = output_bounded(
        command(&python, script, &scratch).arg("--probe"),
        HANG_GUARD,
    );
    let found = match probe {
        Ok(output) if output.status.success() && output.stdout.starts_with(b"GStreamer") => {
            Ok(python)
        }
        Ok(output) => Err(format!(
            "{python:?} cannot run GStreamer in {script} ({PYTHON_ENV} names another Python): {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or_default()
        )),
        Err(error) => Err(format!("{python:?} does not run: {error}")),
    };
    require_capability(found, REQUIRE)
}

/// The headers a version of the server is known to leave out or get wrong; it need not do all of it.
/// A version nobody looked at yet gets the list of the one that was, and a report outside it is news.
fn known_reports(version: &str) -> &'static [&'static str] {
    // `RTP-Info` has the form of RTSP 1.0, and `Session` is there after a TEARDOWN.
    const SEEN_IN_1_28_10: &[&str] = &[
        "Accept-Ranges",
        "Media-Properties",
        "Media-Range",
        "Range",
        "RTP-Info",
        "Seek-Style",
        "Session",
    ];
    if version != "GStreamer 1.28.10" {
        eprintln!("note: {version} is new to this test, which knows GStreamer 1.28.10");
    }
    SEEN_IN_1_28_10
}

/// The server, and the lines it prints.
pub(super) struct Server {
    version: String,
    lines: mpsc::Receiver<String>,
    pub(super) port: u16,
    _process: KillOnDrop,
    _scratch: Scratch,
}

/// The value of `"name": value` in a flat JSON object.
pub fn field(line: &str, name: &str) -> Option<String> {
    let (_, value) = line.split_once(&format!("\"{name}\": "))?;
    let value = value.split([',', '}']).next()?;
    Some(value.trim_matches('"').to_owned())
}

impl Server {
    pub(super) fn start(python: &OsString) -> Self {
        let scratch = scratch_dir("gstreamer-server");
        let mut process = spawn_group(
            command(python, SERVER_SCRIPT, &scratch)
                .arg("--session-timeout")
                .arg(SESSION_TIMEOUT.as_secs().to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .expect("the server starts");
        let stdout = process.0.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        let first = lines.recv_timeout(HANG_GUARD).expect("the server listens");
        Self {
            version: field(&first, "version").expect("a version"),
            port: field(&first, "port").expect("a port").parse().unwrap(),
            lines,
            _process: process,
            _scratch: scratch,
        }
    }

    pub(super) fn url(&self) -> Url {
        uri(&format!("rtsp://127.0.0.1:{}/test", self.port))
    }

    /// The sessions that ended since the last call.
    fn ended(&self) -> Vec<String> {
        let lines = self.lines.try_iter();
        lines.filter_map(|line| field(&line, "ended")).collect()
    }

    fn wait_for_an_end(&self) -> String {
        loop {
            let line = self.lines.recv_timeout(HANG_GUARD).expect("a session ends");
            if let Some(id) = field(&line, "ended") {
                return id;
            }
        }
    }
}

/// The client on a real connection and a real clock.
struct Player {
    client: Client,
    stream: TcpStream,
    epoch: Clock,
    answers: Vec<(RequestId, Method, Box<Answer>)>,
    other: Vec<Event>,
    /// RTP packets and their payload type by channel.
    media: BTreeMap<u8, Vec<u8>>,
    written: Vec<u8>,
    keeps_alive: bool,
}

impl Player {
    fn new(server: &Server) -> Self {
        let mut player = Self {
            client: Client::new(config(server.url().as_str())),
            stream: Self::dial(server),
            epoch: Clock::now(),
            answers: Vec::new(),
            other: Vec::new(),
            media: BTreeMap::new(),
            written: Vec::new(),
            keeps_alive: true,
        };
        let now = player.now();
        player.client.on_connected(Security::Plain, now).unwrap();
        player
    }

    fn dial(server: &Server) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        stream
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    fn step(&mut self) {
        let now = self.now();
        while let Some(action) = self.client.poll(now) {
            let Action::Send(bytes) = action else {
                panic!("{action:?}");
            };
            self.stream.write_all(&bytes).unwrap();
            self.written.extend_from_slice(&bytes);
        }
        let mut buffer = [0; 64 << 10];
        match self.stream.read(&mut buffer) {
            Ok(0) => panic!("the server closed the connection"),
            Ok(count) => self.client.on_data(&buffer[..count], self.now()).unwrap(),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(error) => panic!("{error}"),
        }
        let now = self.now();
        if self.keeps_alive && self.client.next_deadline().is_some_and(|due| due <= now) {
            self.client.on_deadline(now);
        }
        while let Some(event) = self.client.next_event() {
            match event {
                Event::Response {
                    request,
                    method,
                    answer,
                    ..
                } => self.answers.push((request, method, answer)),
                Event::Media { frame, owner, .. } => {
                    assert!(owner.is_some(), "channel {} has an owner", frame.channel);
                    const VERSION_2: u8 = 2;
                    assert_eq!(frame.payload[0] >> 6, VERSION_2, "RTP or RTCP");
                    let kind = frame.payload[1] & 0x7f;
                    self.media.entry(frame.channel).or_default().push(kind);
                }
                other => self.other.push(other),
            }
        }
    }

    fn run_until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let start = Clock::now();
        while !done(self) {
            assert!(start.elapsed() < HANG_GUARD, "waiting for {what}");
            self.step();
        }
    }

    /// Lets several session timeouts pass, in which the session must live by the keep-alive.
    fn hold(&mut self, server: &Server) {
        let start = Clock::now();
        let before = self.requests_written("SET_PARAMETER");
        self.run_until("time to pass", |_| start.elapsed() >= HOLD);
        assert_eq!(server.ended(), Vec::<String>::new(), "the session lives");
        let kept_alive = self.requests_written("SET_PARAMETER") - before;
        let timeouts = HOLD.as_secs() / SESSION_TIMEOUT.as_secs();
        assert!(kept_alive as u64 >= timeouts, "{kept_alive} keep-alives");
    }

    fn answer(&mut self, wanted: RequestId) -> Box<Answer> {
        self.run_until("an answer", |player| {
            player.answers.iter().any(|(id, ..)| *id == wanted)
        });
        let (.., answer) = self
            .answers
            .iter()
            .find(|(id, ..)| *id == wanted)
            .unwrap()
            .clone();
        assert_eq!(answer.status(), StatusCode::Ok, "{answer:?}");
        answer
    }

    fn describe(&mut self, server: &Server) -> (Url, Vec<Url>) {
        let now = self.now();
        let request = self
            .client
            .describe(&server.url(), Default::default(), now)
            .unwrap();
        let answer = self.answer(request);
        let sdp = SdpDescription::parse(core::str::from_utf8(answer.body()).unwrap()).unwrap();
        let control = |attributes: &[broadcast_common::sdp::SdpAttribute]| {
            let control = attributes.iter().find(|a| a.name == "control").unwrap();
            answer.control_uri(control.value.as_deref()).unwrap()
        };
        let streams = sdp.medias.iter().map(|m| control(&m.attributes)).collect();
        (control(&sdp.attributes), streams)
    }

    fn setup(&mut self, session: SessionKey, stream: &Url, channel: u8) -> RequestId {
        let now = self.now();
        self.client
            .setup(session, stream, interleaved(channel), now)
            .unwrap()
    }

    fn play(&mut self, session: SessionKey, aggregate: &Url) -> RequestId {
        let live = PlayRequest::new().with_range(TimeRange::Npt(Interval::From(NptTime::Now)));
        let now = self.now();
        self.client.play(session, aggregate, live, now).unwrap()
    }

    fn pause(&mut self, session: SessionKey, aggregate: &Url) {
        let now = self.now();
        let pause = self.client.pause(session, aggregate, now).unwrap();
        self.answer(pause);
        assert_eq!(self.client.state(session), Some(SessionState::Ready));
    }

    fn requests_written(&self, method: &str) -> usize {
        let text = String::from_utf8_lossy(&self.written);
        text.matches(&format!("{method} rtsp://")).count()
    }
}

/// Plays two streams past several session timeouts, and tears the session down.
fn plays_two_streams(startup: Startup) {
    let Some(python) = python(SERVER_SCRIPT) else {
        return;
    };
    let server = Server::start(&python);
    let mut player = Player::new(&server);
    let (aggregate, streams) = player.describe(&server);
    assert_eq!(streams.len(), 2);

    let session = player.client.open(startup).unwrap();
    let play = match startup {
        Startup::Pipelined => {
            // All three are written before anything is read.
            let requests: Vec<_> = streams
                .iter()
                .zip([0, 2])
                .map(|(stream, channel)| player.setup(session, stream, channel))
                .collect();
            let play = player.play(session, &aggregate);
            assert_eq!(player.client.session_id(session), None);
            for request in requests {
                player.answer(request);
            }
            play
        }
        _ => {
            for (stream, channel) in streams.iter().zip([0, 2]) {
                let request = player.setup(session, stream, channel);
                player.answer(request);
            }
            player.play(session, &aggregate)
        }
    };
    player.answer(play);
    assert_eq!(player.client.state(session), Some(SessionState::Play));
    assert_eq!(player.client.streams(session), streams);
    assert_eq!(
        player.client.session_timeout(session),
        Some(SESSION_TIMEOUT)
    );
    for (stream, channel) in streams.iter().zip([0, 2]) {
        let owner = player.client.channel_owner(channel).unwrap();
        assert_eq!((owner.session(), owner.uri()), (session, stream));
    }

    // Payload types 96 and 0, as the description has them, each on its own channel.
    player.run_until("RTP on both channels", |player| {
        [(0, 96), (2, 0)].iter().all(|(channel, payload_type)| {
            player.media.get(channel).is_some_and(|packets| {
                packets.len() >= FRAMES && packets.iter().all(|kind| kind == payload_type)
            })
        })
    });

    player.hold(&server);
    player.pause(session, &aggregate);
    player.hold(&server);
    player.media.clear();
    let play = player.play(session, &aggregate);
    player.answer(play);
    player.run_until("media after the timeouts", |player| {
        [0, 2]
            .iter()
            .all(|channel| player.media.contains_key(channel))
    });

    let id = player.client.session_id(session).unwrap().to_string();
    let now = player.now();
    let teardown = player.client.teardown(session, &aggregate, now).unwrap();
    player.answer(teardown);
    assert_eq!(player.client.state(session), None);
    let ended = player.other.iter().filter_map(|event| match event {
        Event::SessionEnded {
            session, reason, ..
        } => Some((*session, *reason)),
        _ => None,
    });
    assert_eq!(ended.collect::<Vec<_>>(), [(session, SessionEnd::TornDown)]);
    assert_eq!(server.wait_for_an_end(), id);
    // The answer to the TEARDOWN of its last session says `Connection: close`.
    let mut reports = Vec::new();
    for event in player.other {
        match event {
            Event::Damage(damage) => reports.push(damage.what()),
            Event::SessionEnded { .. } | Event::Disconnected(Disconnect::ServerCloses) => {}
            other => panic!("{other:?}"),
        }
    }
    let known = known_reports(&server.version);
    let unexpected: Vec<_> = reports
        .iter()
        .filter(|what| !known.contains(what))
        .collect();
    assert!(
        unexpected.is_empty(),
        "{} was not seen to cause {unexpected:?}",
        server.version
    );
}

#[test]
fn two_streams_set_up_one_after_the_other_play_past_the_session_timeout() {
    plays_two_streams(Startup::Sequential);
}

#[test]
fn two_streams_set_up_in_a_pipeline_play_past_the_session_timeout() {
    plays_two_streams(Startup::Pipelined);
}

/// The control for the hold in the tests above: without the keep-alive the server ends the paused
/// session, so it is the keep-alive that holds it.
#[test]
fn without_the_keep_alive_the_server_ends_a_paused_session() {
    let Some(python) = python(SERVER_SCRIPT) else {
        return;
    };
    let server = Server::start(&python);
    let mut player = Player::new(&server);
    let (aggregate, streams) = player.describe(&server);
    player.keeps_alive = false;
    let session = player.client.open(Startup::Pipelined).unwrap();
    player.setup(session, &streams[0], 0);
    let play = player.play(session, &aggregate);
    player.answer(play);
    player.pause(session, &aggregate);
    let mut ended = Vec::new();
    player.run_until("the server to end the session", |_| {
        ended.extend(server.ended());
        !ended.is_empty()
    });
    let id = player.client.session_id(session).unwrap().to_string();
    assert_eq!(ended, [id]);
}

/// RFC 7826 §10.4 on a real server: the session outlives its connection, and one keep-alive tells the
/// server where it is now.
#[test]
fn a_paused_session_goes_on_over_a_new_connection() {
    let Some(python) = python(SERVER_SCRIPT) else {
        return;
    };
    let server = Server::start(&python);
    let mut player = Player::new(&server);
    let (aggregate, streams) = player.describe(&server);
    let session = player.client.open(Startup::Pipelined).unwrap();
    player.setup(session, &streams[0], 0);
    let play = player.play(session, &aggregate);
    player.answer(play);
    player.pause(session, &aggregate);
    let id = player.client.session_id(session).cloned();

    player.client.on_closed(player.now());
    player.stream = Player::dial(&server);
    player.written.clear();
    let now = player.now();
    player.client.on_connected(Security::Plain, now).unwrap();
    player.step();
    assert_eq!(player.requests_written("SET_PARAMETER"), 1);
    player.hold(&server);
    assert_eq!(player.client.session_id(session).cloned(), id);
    assert_eq!(player.client.state(session), Some(SessionState::Ready));

    // The channels belonged to the old connection.
    assert_eq!(player.client.channel_owner(0), None);
    let setup = player.setup(session, &streams[0], 4);
    player.answer(setup);
    let play = player.play(session, &aggregate);
    player.answer(play);
    player.media.clear();
    player.run_until("RTP on the new channel", |player| {
        player.media.contains_key(&4)
    });
}
