//! A [`Session`] on real TCP connections and a real clock, for tests against a real RTSP peer.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant as Clock};

use broadcast_client::{Action, Config, ConnId, Event, Session};
use broadcast_core::stage::Instant;
use url::Url;

const READ_TIMEOUT: Duration = Duration::from_millis(5);
const READ_CHUNK: usize = 64 * 1024;

pub struct TcpHost {
    pub session: Session,
    epoch: Clock,
    stream: Option<(ConnId, TcpStream)>,
    pub events: Vec<Event>,
    pub connects: usize,
    pub sent: Vec<Vec<u8>>,
}

impl TcpHost {
    pub fn open(url: &str, config: Config) -> Self {
        let epoch = Clock::now();
        let session = Session::open(
            Url::parse(url).expect("a URL"),
            config,
            Instant::after_epoch(Duration::ZERO),
        )
        .expect("the session opens");
        Self {
            session,
            epoch,
            stream: None,
            events: Vec::new(),
            connects: 0,
            sent: Vec::new(),
        }
    }

    pub fn credentials(&mut self, credentials: broadcast_auth::Credentials) {
        let now = self.now();
        self.session
            .set_credentials(credentials, now)
            .expect("credentials");
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.epoch.elapsed())
    }

    pub fn elapsed(&self) -> Duration {
        self.epoch.elapsed()
    }

    fn actions(&mut self) {
        let now = self.now();
        while let Some(action) = self.session.poll(now) {
            match action {
                Action::TcpConnect {
                    conn, host, port, ..
                } => {
                    self.connects += 1;
                    match TcpStream::connect((host.as_str(), port)) {
                        Ok(stream) => {
                            stream
                                .set_read_timeout(Some(READ_TIMEOUT))
                                .expect("timeout");
                            stream.set_nodelay(true).expect("nodelay");
                            self.stream = Some((conn, stream));
                            self.session.on_connected(conn, now);
                        }
                        Err(_) => self.session.on_closed(conn, None, now),
                    }
                }
                Action::Send { conn, bytes } => {
                    self.sent.push(bytes.to_vec());
                    if let Some((open, stream)) = self.stream.as_mut()
                        && *open == conn
                    {
                        let _ = stream.write_all(&bytes);
                    }
                }
                Action::Close { conn } if self.stream.as_ref().is_some_and(|(c, _)| *c == conn) => {
                    self.stream = None;
                }
                _ => {}
            }
        }
    }

    pub fn step(&mut self) {
        self.actions();
        let mut buffer = vec![0u8; READ_CHUNK];
        if let Some((conn, stream)) = self.stream.as_mut() {
            match stream.read(&mut buffer) {
                Ok(0) => {
                    let conn = *conn;
                    self.stream = None;
                    let now = self.now();
                    self.session.on_closed(conn, None, now);
                }
                Ok(count) => {
                    let conn = *conn;
                    let now = self.now();
                    self.session.on_data(conn, &buffer[..count], now);
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => {
                    let conn = *conn;
                    self.stream = None;
                    let now = self.now();
                    self.session.on_closed(conn, None, now);
                }
            }
        } else {
            std::thread::sleep(READ_TIMEOUT);
        }
        self.actions();
        while let Some(event) = self.session.next_event() {
            self.events.push(event);
        }
    }

    pub fn run_until(&mut self, limit: Duration, mut done: impl FnMut(&[Event]) -> bool) -> bool {
        let start = Clock::now();
        while start.elapsed() < limit {
            self.step();
            if done(&self.events) {
                return true;
            }
        }
        false
    }
}
