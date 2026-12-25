//! `examples/v2_router.rs`: one port, both versions, over real sockets.

#[path = "../../../examples/v2_router.rs"]
pub(super) mod v2_router;

use core::time::Duration;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use rtsp_runtime::v2::AcceptVersions;

const PATIENCE: Duration = Duration::from_secs(30);

struct Example {
    address: SocketAddr,
    is_done: Arc<AtomicBool>,
    server: Option<JoinHandle<Result<(), String>>>,
}

impl Example {
    fn start(accept: AcceptVersions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let is_done = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&is_done);
        let server = std::thread::spawn(move || {
            v2_router::serve(&listener, accept, || done.load(Ordering::Relaxed))
                .map_err(|e| e.to_string())
        });
        Self {
            address,
            is_done,
            server: Some(server),
        }
    }

    fn stop(mut self) {
        self.is_done.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap().unwrap();
    }

    fn say(&self, request: &str) -> String {
        let mut socket = TcpStream::connect(self.address).unwrap();
        socket.set_read_timeout(Some(PATIENCE)).unwrap();
        socket.write_all(request.as_bytes()).unwrap();
        let mut buffer = [0; 1024];
        let count = socket.read(&mut buffer).unwrap();
        String::from_utf8_lossy(&buffer[..count]).into_owned()
    }
}

#[test]
fn a_1_0_client_and_a_2_0_client_play_from_one_port_at_the_same_time() {
    let example = Example::start(AcceptVersions::both());
    let address = example.address;
    let one = std::thread::spawn(move || v2_router::watch_1(address).map_err(|e| e.to_string()));
    let two =
        std::thread::spawn(move || v2_router::tone::watch(address).map_err(|e| e.to_string()));
    assert_eq!(one.join().unwrap().unwrap(), 5);
    two.join().unwrap().unwrap();
    example.stop();
}

#[test]
fn many_clients_of_both_versions_at_once() {
    let example = Example::start(AcceptVersions::both());
    let address = example.address;
    let clients: Vec<_> = (0..6)
        .map(|n| {
            std::thread::spawn(move || {
                if n % 2 == 0 {
                    v2_router::watch_1(address)
                        .map(drop)
                        .map_err(|e| e.to_string())
                } else {
                    v2_router::tone::watch(address).map_err(|e| e.to_string())
                }
            })
        })
        .collect();
    for client in clients {
        client.join().unwrap().unwrap();
    }
    example.stop();
}

#[test]
fn the_wrong_version_gets_505_in_its_own_version_over_a_socket() {
    let only_2 = Example::start(AcceptVersions::only(rtsp_runtime::v2::RtspVersion::V2));
    let got = only_2.say("OPTIONS rtsp://h/tone RTSP/1.0\r\nCSeq: 1\r\n\r\n");
    assert!(got.starts_with("RTSP/1.0 505 "), "{got}");
    only_2.stop();
    let only_1 = Example::start(AcceptVersions::only(rtsp_runtime::v2::RtspVersion::V1));
    let got = only_1.say("OPTIONS rtsp://h/tone RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    assert!(got.starts_with("RTSP/2.0 505 "), "{got}");
    only_1.stop();
}

#[test]
fn the_example_runs() {
    let _: fn() -> _ = v2_router::main;
    v2_router::demonstrate().unwrap();
}
