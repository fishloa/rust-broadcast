//! SRT encryption of the `srt` input and the `srt_push` output (#5248), read
//! on the wire by a relay and against libsrt's `srt-live-transmit`. The libsrt
//! tests skip loudly without the tool and fail under `SRT_REQUIRE_LIBSRT=1`.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead as _;
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{Value, json};
use srt_runtime::handshake_sm::{HandshakeOutput, RejectionReason};
use srt_runtime::io::{SrtListener, SrtSocketConfig};
use srt_runtime::km_refresh::KmRefreshThresholds;
use srt_runtime::packet::{
    ControlPacket, DataPacket, EncryptionField, EncryptionKeyField, ExtensionType,
    HandshakeExtensionFlags, HandshakeType, SrtPacket,
};
use srt_runtime::{HandshakeConfig, ListenerHandshake};
use tokio::net::UdpSocket;

use super::damaged_archive_start::Origin;
use crate::config::{Route, SrtEncryptionSpec};
use crate::push::{PushTransport, SrtTransport, SrtTransportConfig};
use crate::source::damage_log_tests::{Capture, capture};
use crate::support::shared_it::fixture_string;

const DEADLINE: Duration = Duration::from_secs(40);
const PASSPHRASE: &str = "S3CRET-of-both-ends";
const WRONG: &str = "S3CRET-of-another";
const LOOPBACK: &str = "127.0.0.1:0";
const DATAGRAM: usize = 7 * 188;
const REFRESH_PACKETS: u64 = 50;
const ANNOUNCE_PACKETS: u64 = 5;
const SWITCHES: usize = 2;
const DROP_EVERY: u64 = 40;

#[derive(Default)]
struct Data {
    clear: u64,
    encrypted: u64,
    lost: u64,
    /// The key parity of every encrypted packet, by its place in the stream.
    odd: BTreeMap<u32, bool>,
    first: Option<u32>,
}

impl Data {
    /// Count a DATA packet; whether to drop it, once, for a lossy link.
    fn note(&mut self, datagram: &[u8], lossy: bool) -> bool {
        let Ok(packet) = DataPacket::parse(datagram) else {
            return false;
        };
        if packet.key_flag == EncryptionKeyField::NotEncrypted {
            self.clear += 1;
            return false;
        }
        let first = *self.first.get_or_insert(packet.seq_number);
        let place = packet.seq_number.wrapping_sub(first) % (1 << 31);
        let odd = packet.key_flag == EncryptionKeyField::Odd;
        let new = self.odd.insert(place, odd).is_none();
        self.encrypted += 1;
        let lose = lossy && new && self.encrypted.is_multiple_of(DROP_EVERY);
        self.lost += u64::from(lose);
        lose
    }

    fn key_switches(&self) -> usize {
        let next = self.odd.values().skip(1);
        self.odd.values().zip(next).filter(|(a, b)| a != b).count()
    }
}

/// Relays between any number of callers and `listener`, and reads what passes.
struct Wire {
    addr: SocketAddr,
    data: Arc<Mutex<Data>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Wire {
    async fn to(listener: SocketAddr, lossy: bool) -> Self {
        let front = Arc::new(UdpSocket::bind(LOOPBACK).await.expect("bind"));
        let addr = front.local_addr().expect("address");
        let data = Arc::new(Mutex::new(Data::default()));
        let seen = Arc::clone(&data);
        let task = tokio::spawn(async move {
            let mut backs: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
            let mut answers = tokio::task::JoinSet::new();
            let mut buffer = vec![0u8; 2048];
            loop {
                let Ok((n, caller)) = front.recv_from(&mut buffer).await else {
                    continue;
                };
                if let Entry::Vacant(new) = backs.entry(caller) {
                    let back = Arc::new(UdpSocket::bind(LOOPBACK).await.expect("bind"));
                    back.connect(listener).await.expect("connect");
                    new.insert(Arc::clone(&back));
                    let (front, seen) = (Arc::clone(&front), Arc::clone(&seen));
                    answers.spawn(async move {
                        let mut buffer = vec![0u8; 2048];
                        loop {
                            let Ok(n) = back.recv(&mut buffer).await else {
                                continue;
                            };
                            if !seen.lock().note(&buffer[..n], lossy) {
                                let _ = front.send_to(&buffer[..n], caller).await;
                            }
                        }
                    });
                }
                let lose = seen.lock().note(&buffer[..n], lossy);
                if !lose {
                    let _ = backs[&caller].send(&buffer[..n]).await;
                }
            }
        });
        Self { addr, data, task }
    }

    fn key_switches(&self) -> usize {
        self.data.lock().key_switches()
    }

    fn assert_encrypted(&self) {
        let data = self.data.lock();
        assert!(data.encrypted > 0, "no media passed");
        assert_eq!(data.clear, 0, "media went out in the clear");
    }
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn free_address() -> SocketAddr {
    ([127, 0, 0, 1], test_fixtures::process::free_udp_port()).into()
}

fn input_route(name: &str, endpoint: Value, passphrase: Option<&str>) -> Route {
    let mut input = endpoint;
    input["type"] = "srt".into();
    if let Some(passphrase) = passphrase {
        input["passphrase"] = passphrase.into();
    }
    serde_json::from_value(json!({"name": name, "input": input, "outputs": ["llhls"]}))
        .expect("route")
}

fn push_route(name: &str, to: SocketAddr, passphrase: &str, pbkeylen: u8) -> Route {
    serde_json::from_value(json!({
        "name": name,
        "input": {"type": "file", "path": fixture_string("ts/h264-aac.ts"), "loop": true},
        "outputs": ["llhls", {"srt_push": {
            "url": format!("srt://{to}"), "passphrase": passphrase, "pbkeylen": pbkeylen,
        }}],
    }))
    .expect("route")
}

fn encryption() -> SrtEncryptionSpec {
    SrtEncryptionSpec::default().with_passphrase(PASSPHRASE)
}

async fn encrypted_listener(passphrase: &str) -> SrtListener {
    let handshake = SrtEncryptionSpec::default()
        .with_passphrase(passphrase)
        .apply(HandshakeConfig::for_profile(
            broadcast_core::Profile::Server,
        ))
        .expect("handshake");
    SrtListener::bind(
        LOOPBACK,
        SrtSocketConfig::new(
            handshake,
            crate::source::srt::io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("bind")
}

fn assert_no_secret(log: &Capture) {
    let text = log.all_lines().join("\n");
    assert!(!text.contains("S3CRET"), "{text}");
}

/// `srt-live-transmit` and what it said.
struct Libsrt {
    _process: test_fixtures::process::KillOnDrop,
    said: Arc<Mutex<String>>,
}

impl Libsrt {
    fn is_there() -> bool {
        test_fixtures::process::require_tool_lenient(
            "srt-live-transmit",
            "-version",
            "SRT_REQUIRE_LIBSRT",
        )
    }

    fn start(from: &str, to: &str) -> Self {
        let mut command = Command::new(test_fixtures::process::tool("srt-live-transmit"));
        command
            .args(["-verbose", "-loglevel:note", "-chunk:1316", from, to])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut process = test_fixtures::process::spawn_group(&mut command).expect("spawn");
        let stderr = process.0.stderr.take().expect("stderr");
        let said = Arc::new(Mutex::new(String::new()));
        let heard = Arc::clone(&said);
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                let mut heard = heard.lock();
                heard.push_str(&line);
                heard.push('\n');
            }
        });
        Self {
            _process: process,
            said,
        }
    }
}

fn libsrt_options(passphrase: &str) -> String {
    format!(
        "passphrase={passphrase}&kmrefreshrate={REFRESH_PACKETS}&kmpreannounce={ANNOUNCE_PACKETS}"
    )
}

/// Sends the fixture to a UDP port for as long as it lives.
struct Feed(tokio::task::JoinHandle<()>);

impl Drop for Feed {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Feed {
    async fn to(port: u16) -> Self {
        let socket = UdpSocket::bind(LOOPBACK).await.expect("bind");
        let ts = test_fixtures::read("ts/h264-aac.ts");
        Self(tokio::spawn(async move {
            loop {
                for datagram in ts.chunks(DATAGRAM) {
                    let _ = socket.send_to(datagram, ("127.0.0.1", port)).await;
                    tokio::time::sleep(Duration::from_millis(4)).await;
                }
            }
        }))
    }
}

#[tokio::test]
async fn a_push_refreshes_its_keys_on_a_lossy_link_and_every_byte_arrives() {
    const DATAGRAMS: u32 = 300;
    let mut listener = encrypted_listener(PASSPHRASE).await;
    let wire = Wire::to(listener.local_addr().expect("address"), true).await;
    let receiving = tokio::spawn(async move {
        let mut peer = listener.accept().await.expect("accept");
        let mut received = Vec::new();
        while received.len() < DATAGRAMS as usize {
            received.push(peer.recv().await.expect("recv").expect("more"));
        }
        received
    });
    let mut config = SrtTransportConfig::default().with_encryption(encryption());
    config.io = config.io.with_km_refresh_thresholds(
        KmRefreshThresholds::new(REFRESH_PACKETS, ANNOUNCE_PACKETS).expect("thresholds"),
    );
    let mut push = SrtTransport::connect(&format!("srt://{}", wire.addr), &config)
        .await
        .expect("connect");
    let datagram = |n: u32| n.to_be_bytes().repeat(DATAGRAM / 4);
    for n in 0..DATAGRAMS {
        push.send(&datagram(n)).await.expect("send");
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    let received = tokio::time::timeout(DEADLINE, receiving)
        .await
        .expect("all of it")
        .expect("join");
    for (n, received) in (0..DATAGRAMS).zip(&received) {
        assert_eq!(received[..], datagram(n), "datagram {n}");
    }
    wire.assert_encrypted();
    assert!(wire.key_switches() >= SWITCHES, "{}", wire.key_switches());
    assert!(wire.data.lock().lost > 0, "the link lost nothing");
}

#[tokio::test]
async fn an_encrypted_push_plays_on_an_encrypted_route_and_neither_tells_the_passphrase() {
    let (log, _guard) = capture();
    let address = free_address();
    let wire = Wire::to(address, false).await;
    let listen = json!({"listen": address.to_string()});
    let mut origin = Origin::start(
        vec![
            input_route("in", listen, Some(PASSPHRASE)),
            push_route("out", wire.addr, PASSPHRASE, 32),
        ],
        true,
    );
    origin.wait_until_played("in").await;
    wire.assert_encrypted();
    let sending = origin.push_report("out", |push| {
        push["state"] == "live" && push["units_sent"].as_u64() > Some(0)
    });
    let sending = sending.await;
    assert_eq!(sending["kind"], "srt_push");
    assert!(sending["bytes_sent"].as_u64() > Some(0), "{sending}");
    for name in ["in", "out"] {
        let status = origin.status(name).await.expect("status").to_string();
        assert!(!status.contains("S3CRET"), "{status}");
    }
    assert!(!crate::prometheus::install().render().contains("S3CRET"));
    assert!(
        !log.all_lines().concat().contains("no passphrase"),
        "an encrypted listener is not an open one"
    );
    assert_no_secret(&log);
}

#[tokio::test]
async fn an_encrypted_push_connects_again_with_new_keys() {
    let mut listener = encrypted_listener(PASSPHRASE).await;
    let wire = Wire::to(listener.local_addr().expect("address"), false).await;
    let _origin = Origin::start(vec![push_route("out", wire.addr, PASSPHRASE, 16)], false);
    for _ in 0..3 {
        let mut peer = tokio::time::timeout(DEADLINE, listener.accept())
            .await
            .expect("the push connects")
            .expect("accept");
        for _ in 0..20 {
            let media = tokio::time::timeout(DEADLINE, peer.recv());
            let media = media.await.expect("media").expect("recv").expect("more");
            assert!(media.chunks(188).all(|packet| packet[0] == 0x47));
        }
    }
    wire.assert_encrypted();
}

/// Both a listener without the passphrase and one with another get a request
/// and no media; so does one that says yes without having the key.
#[tokio::test]
async fn a_push_sends_no_media_to_a_peer_without_its_key() {
    let clear = SrtListener::bind(
        LOOPBACK,
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::source::srt::io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("bind");
    let other = encrypted_listener(WRONG).await;
    let credulous = credulous_listener().await;
    for (peer, reason) in [
        (
            clear.local_addr().expect("address"),
            RejectionReason::Unsecure,
        ),
        (
            other.local_addr().expect("address"),
            RejectionReason::BadSecret,
        ),
        (credulous, RejectionReason::BadSecret),
    ] {
        let wire = Wire::to(peer, false).await;
        let config = SrtTransportConfig::default().with_encryption(encryption());
        let refused = SrtTransport::connect(&format!("srt://{}", wire.addr), &config).await;
        match refused {
            Err(srt_runtime::Error::Rejected(why)) => assert_eq!(why, reason),
            other => panic!("not refused: {other:?}"),
        }

        let (log, _guard) = capture();
        let origin = Origin::start(vec![push_route("out", wire.addr, PASSPHRASE, 16)], true);
        let refused = origin.push_report("out", |push| !push["last_error"].is_null());
        let refused = refused.await;
        let why = refused["last_error"].as_str().expect("a text");
        assert!(why.contains(&reason.to_string()), "{refused}");
        assert_eq!(refused["state"], "backing_off");
        assert_eq!(refused["bytes_sent"], 0);
        assert!(!refused.to_string().contains("S3CRET"), "{refused}");
        eventually("the refusal is logged", || {
            log.all_lines().iter().any(|line| {
                line.contains("push connect failed") && line.contains(&reason.to_string())
            })
        })
        .await;
        let data = wire.data.lock();
        assert_eq!((data.clear, data.encrypted), (0, 0), "media was sent");
        assert_no_secret(&log);
    }
}

/// Accepts any caller as if nobody had asked for encryption.
async fn credulous_listener() -> SocketAddr {
    let socket = UdpSocket::bind(LOOPBACK).await.expect("bind");
    let address = socket.local_addr().expect("address");
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 2048];
        let mut handshake = None;
        loop {
            let (n, caller) = socket.recv_from(&mut buffer).await.expect("recv");
            let Ok(SrtPacket::Control(ControlPacket::Handshake(mut request))) =
                SrtPacket::parse(&buffer[..n])
            else {
                continue;
            };
            if request.handshake_type == HandshakeType::Induction {
                let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server);
                handshake = Some(ListenerHandshake::new(7, 7, config));
            } else {
                const HSREQ_ONLY: u16 = 1;
                request.encryption_field = EncryptionField::NoEncryption;
                request.extension_field = HandshakeExtensionFlags::new(HSREQ_ONLY);
                request
                    .extensions
                    .0
                    .retain(|block| block.ext_type == ExtensionType::HsReq);
            }
            let Some(handshake) = handshake.as_mut() else {
                continue;
            };
            let outputs = handshake
                .feed(&ControlPacket::Handshake(request))
                .unwrap_or_default();
            for output in outputs {
                match output {
                    HandshakeOutput::Send(bytes) => {
                        let _ = socket.send_to(&bytes, caller).await;
                    }
                    HandshakeOutput::Rejected(reason) => panic!("refused: {reason}"),
                    _ => {}
                }
            }
        }
    });
    address
}

#[tokio::test]
async fn a_caller_input_takes_nothing_from_a_peer_without_its_key() {
    let other = encrypted_listener(WRONG).await;
    for peer in [
        other.local_addr().expect("address"),
        credulous_listener().await,
    ] {
        let (log, _guard) = capture();
        let route = input_route("in", json!({"remote": peer.to_string()}), Some(PASSPHRASE));
        let _origin = Origin::start(vec![route], false);
        eventually("the refusal is logged", || {
            log.all_lines()
                .iter()
                .any(|line| line.contains("REJ_BADSECRET"))
        })
        .await;
        assert_no_secret(&log);
    }
}

#[tokio::test]
async fn a_route_plays_an_encrypted_libsrt_caller_and_the_one_after_it() {
    if !Libsrt::is_there() {
        return;
    }
    let (log, _guard) = capture();
    let address = free_address();
    let wire = Wire::to(address, true).await;
    let listen = json!({"listen": address.to_string()});
    let mut origin = Origin::start(vec![input_route("in", listen, Some(PASSPHRASE))], false);
    let media_port = test_fixtures::process::free_udp_port();
    let _feed = Feed::to(media_port).await;
    let caller = |options: &str| {
        Libsrt::start(
            &format!("udp://127.0.0.1:{media_port}"),
            &format!("srt://{}?{options}", wire.addr),
        )
    };
    let logged = |reason: &str| {
        log.all_lines()
            .iter()
            .filter(|line| line.contains("SRT listener refused callers") && line.contains(reason))
            .count()
    };

    let clear = caller("");
    eventually("a caller without encryption is refused", || {
        logged("does not encrypt") > 0
    })
    .await;
    drop(clear);
    let wrong = caller(&libsrt_options(WRONG));
    eventually("a wrong passphrase is refused", || {
        logged("another passphrase") > 0
    })
    .await;
    drop(wrong);
    {
        let data = wire.data.lock();
        assert_eq!(
            (data.clear, data.encrypted),
            (0, 0),
            "a refused caller sent"
        );
    }

    let first = caller(&libsrt_options(PASSPHRASE));
    origin.wait_until_played("in").await;
    eventually("the caller refreshes its key", || {
        wire.key_switches() >= SWITCHES
    })
    .await;
    drop(first);
    wire.assert_encrypted();
    assert!(wire.data.lock().lost > 0, "the link lost nothing");
    let media_before = wire.data.lock().encrypted;
    let _second = caller(&format!("{}&pbkeylen=32", libsrt_options(PASSPHRASE)));
    eventually("the next caller sends", || {
        wire.data.lock().encrypted > media_before + 100
    })
    .await;
    origin.wait_until_played("in").await;
    wire.assert_encrypted();
    assert_no_secret(&log);
}

#[tokio::test]
async fn an_encrypted_libsrt_caller_is_refused_by_an_open_route_and_logged() {
    if !Libsrt::is_there() {
        return;
    }
    let (log, _guard) = capture();
    let address = free_address();
    let listen = json!({"listen": address.to_string()});
    let _origin = Origin::start(vec![input_route("in", listen, None)], false);
    let media_port = test_fixtures::process::free_udp_port();
    let _feed = Feed::to(media_port).await;
    let caller = Libsrt::start(
        &format!("udp://127.0.0.1:{media_port}"),
        &format!("srt://{address}?{}", libsrt_options(PASSPHRASE)),
    );
    eventually("the refusal is logged", || {
        log.all_lines()
            .concat()
            .contains("the caller encrypts; this listener has no passphrase")
    })
    .await;
    eventually("libsrt is told why", || {
        caller.said.lock().to_lowercase().contains("password")
    })
    .await;
}

#[tokio::test]
async fn a_caller_input_plays_an_encrypted_libsrt_listener() {
    if !Libsrt::is_there() {
        return;
    }
    let address = free_address();
    let media_port = test_fixtures::process::free_udp_port();
    let _feed = Feed::to(media_port).await;
    let _listener = Libsrt::start(
        &format!("udp://127.0.0.1:{media_port}"),
        &format!("srt://:{}?{}", address.port(), libsrt_options(PASSPHRASE)),
    );
    let wire = Wire::to(address, true).await;
    let mut route = json!({"remote": wire.addr.to_string()});
    route["pbkeylen"] = 24.into();
    let mut origin = Origin::start(vec![input_route("in", route, Some(PASSPHRASE))], false);
    origin.wait_until_played("in").await;
    eventually("the listener refreshes its key", || {
        wire.key_switches() >= SWITCHES
    })
    .await;
    wire.assert_encrypted();
}

#[tokio::test]
async fn a_push_plays_on_an_encrypted_libsrt_listener_and_only_with_its_passphrase() {
    if !Libsrt::is_there() {
        return;
    }
    for (passphrase, pbkeylen) in [
        (PASSPHRASE, 16),
        (PASSPHRASE, 24),
        (PASSPHRASE, 32),
        (WRONG, 16),
    ] {
        let (log, _guard) = capture();
        let sink = UdpSocket::bind(LOOPBACK).await.expect("bind");
        let address = free_address();
        let _listener = Libsrt::start(
            &format!("srt://:{}?passphrase={PASSPHRASE}", address.port()),
            &format!("udp://{}", sink.local_addr().expect("address")),
        );
        let wire = Wire::to(address, true).await;
        let _origin = Origin::start(
            vec![push_route("out", wire.addr, passphrase, pbkeylen)],
            false,
        );
        if passphrase == WRONG {
            eventually("the refusal is logged", || {
                log.all_lines().concat().contains("REJ_BADSECRET")
            })
            .await;
            assert_eq!(wire.data.lock().encrypted, 0);
        } else {
            let mut datagram = [0u8; 2048];
            for _ in 0..100 {
                let received = tokio::time::timeout(DEADLINE, sink.recv(&mut datagram));
                let n = received.await.expect("media").expect("recv");
                assert!(n > 0 && n % 188 == 0, "{n} bytes");
                assert!(datagram[..n].chunks(188).all(|packet| packet[0] == 0x47));
            }
            wire.assert_encrypted();
        }
        assert_eq!(wire.data.lock().clear, 0);
        assert_no_secret(&log);
    }
}
