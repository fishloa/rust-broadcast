//! `examples/v2_server.rs` against clients that do as they like.

#[path = "../../../examples/v2_server.rs"]
pub(crate) mod v2_server;

use core::time::Duration;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use super::bench::{Got, wire};
use rtsp_runtime::InterleavedFrame;

const PATIENCE: Duration = Duration::from_secs(30);

struct Example {
    address: SocketAddr,
    is_done: Arc<AtomicBool>,
    server: Option<JoinHandle<Result<(), String>>>,
}

impl Example {
    fn start(timeout: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let is_done = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&is_done);
        let server = std::thread::spawn(move || {
            let served = v2_server::serve(&listener, timeout, Duration::ZERO, || {
                done.load(Ordering::Relaxed)
            });
            served.map_err(|error| error.to_string())
        });
        Self {
            address,
            is_done,
            server: Some(server),
        }
    }

    fn client(&self) -> Raw {
        let socket = TcpStream::connect(self.address).unwrap();
        socket.set_read_timeout(Some(PATIENCE)).unwrap();
        socket.set_write_timeout(Some(PATIENCE)).unwrap();
        Raw {
            socket,
            received: Vec::new(),
            tone: format!("rtsp://{}/tone", self.address),
        }
    }

    fn stop(mut self) {
        self.is_done.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap().unwrap();
    }
}

struct Raw {
    socket: TcpStream,
    received: Vec<u8>,
    tone: String,
}

impl Raw {
    /// The response to a request; frames before it are passed over.
    fn ask(&mut self, method: &str, headers: &str) -> Got {
        let text = wire(&format!(
            "{method} {} RTSP/2.0\nCSeq: 1\n{headers}",
            self.tone
        ));
        self.socket.write_all(text.as_bytes()).unwrap();
        let mut buffer = [0; 4096];
        loop {
            while let Ok(Some((_, used))) = InterleavedFrame::parse(&self.received) {
                self.received.drain(..used);
            }
            let is_frame = self.received.first() == Some(&b'$');
            if !is_frame
                && let Ok((_, used)) = rtsp_types::Message::<Vec<u8>>::parse(&self.received)
            {
                let response: Vec<_> = self.received.drain(..used).collect();
                return super::bench::read_all(&response).0.remove(0);
            }
            let count = self.socket.read(&mut buffer).unwrap();
            assert_ne!(count, 0, "{method}: the connection is over");
            self.received.extend_from_slice(&buffer[..count]);
        }
    }

    fn set_up(&mut self, formats: &str, more: &str) -> Got {
        let headers = format!(
            "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\nAccept-Ranges: {formats}\n{more}"
        );
        self.ask("SETUP", &headers)
    }
}

/// With the client it has itself, which is what `main` does without an address.
#[test]
fn the_example_runs() {
    let _: fn() -> _ = v2_server::main;
    v2_server::demonstrate().unwrap();
}

/// A request the tone has no answer for costs that request.
#[test]
fn a_request_out_of_place_ends_only_itself() {
    let example = Example::start(v2_server::SESSION_TIMEOUT);
    let mut client = example.client();
    let refused = client.set_up("clock", "");
    assert_eq!(
        (refused.status, refused.header("Accept-Ranges")),
        (456, Some("npt"))
    );
    let made = client.set_up("npt", "");
    let named = format!("Session: {}\n", made.session().unwrap());
    assert_eq!(client.ask("PLAY", &named).status, 200);
    assert_eq!(client.set_up("npt", &named).status, 455);
    let both = format!("{named}Range: clock=20261224T110000Z-\n");
    assert_eq!(client.ask("PLAY", &both).status, 456);
    assert_eq!(client.ask("PAUSE", &named).status, 200);
    assert_eq!(example.client().set_up("npt", "").status, 200);
    example.stop();
}

/// A client that asks and never reads is dropped, and the others do not notice.
#[test]
fn a_client_that_does_not_read_stops_nobody() {
    let example = Example::start(v2_server::SESSION_TIMEOUT);
    let mut stuck = example.client();
    let made = stuck.set_up("npt", "");
    let named = format!("Session: {}\n", made.session().unwrap());
    assert_eq!(stuck.ask("PLAY", &named).status, 200);
    stuck.socket.set_nonblocking(true).unwrap();
    let options = wire("OPTIONS * RTSP/2.0\nCSeq: 1").repeat(1000);
    let mut client = example.client();
    let started = Instant::now();
    let mut at = 0;
    loop {
        assert!(started.elapsed() < PATIENCE, "the client is still there");
        // Whole requests one after the other, so that nothing but its silence is wrong with it.
        match stuck.socket.write(&options.as_bytes()[at..]) {
            Ok(count) => at = (at + count) % options.len(),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        let asked = Instant::now();
        assert_eq!(client.ask("OPTIONS", "").status, 200);
        assert!(asked.elapsed() < Duration::from_secs(5));
    }
    example.stop();
}

/// The server says that it stops: TEARDOWN of everything (RFC 7826 §13.7.2). It waits for the answers,
/// and then the connections end.
#[test]
fn everybody_is_told_when_the_server_stops() {
    let example = Example::start(v2_server::SESSION_TIMEOUT);
    let mut client = example.client();
    assert_eq!(client.set_up("npt", "").status, 200);
    let mut idle = example.client();
    assert_eq!(idle.ask("OPTIONS", "").status, 200);
    example.is_done.store(true, Ordering::Relaxed);
    for client in [&mut client, &mut idle] {
        let mut text = String::new();
        let mut buffer = [0; 4096];
        while !text.ends_with("\r\n\r\n") {
            let count = client.socket.read(&mut buffer).unwrap();
            assert_ne!(count, 0, "{text}");
            text.push_str(core::str::from_utf8(&buffer[..count]).unwrap());
        }
        assert!(text.starts_with("TEARDOWN * RTSP/2.0\r\n"), "{text}");
        assert!(text.contains("Terminate-Reason: Server-Admin;user-msg=\"The tone is over.\"\r\n"));
        assert!(!text.contains("Session:"), "{text}");
        let answer = b"RTSP/2.0 200 OK\r\nCSeq: 0\r\n\r\n";
        client.socket.write_all(answer).unwrap();
        assert_eq!(client.socket.read(&mut buffer).unwrap(), 0, "the end");
    }
    example.stop();
}

/// More sessions than the server may have, made by clients that go without a TEARDOWN.
#[test]
fn clients_that_vanish_leave_room() {
    let example = Example::start(1);
    let mut made = 0;
    let started = Instant::now();
    while made < 150 {
        assert!(started.elapsed() < PATIENCE, "{made} sessions");
        let mut client = example.client();
        for _ in 0..4 {
            match client.set_up("npt", "").status {
                200 => made += 1,
                503 => std::thread::sleep(Duration::from_millis(20)),
                other => panic!("{other}"),
            }
        }
    }
    example.stop();
}
