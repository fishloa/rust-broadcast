//! libsrt key-refresh interop (issues #4994, #4998): refreshed keys must
//! survive two or more switches in every direction between our tokio sockets
//! and a real `srt-live-transmit` peer, under AES-128 and AES-256:
//!
//! - our caller sends to a libsrt listener, and receives from one;
//! - our listener receives from a libsrt caller, and sends to one.
//!
//! Every datagram passes through a relay that reads the `KK` field of each
//! encrypted DATA packet, so a key switch is observed on the wire rather than
//! inferred from a log: each direction must flip parity at least `SWITCHES`
//! times. Every payload carries its index, so a refused or undecryptable key
//! shows up as a missing payload, and libsrt's own log must never report a
//! refreshed Key Material as `BADSECRET`. libsrt refreshes after
//! `kmrefreshrate` packets; our side after `REFRESH_PERIOD` packets.
//!
//! Skips loudly without the binary, and hard-fails under
//! `SRT_REQUIRE_LIBSRT=1`.

#![cfg(all(feature = "tokio", feature = "crypto"))]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use test_fixtures::process::KillOnDrop;
use tokio::net::UdpSocket as TokioUdpSocket;

use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, KeySeed};
use srt_runtime::io::{IoConfig, SrtListener, SrtSocket, SrtSocketConfig};
use srt_runtime::km_refresh::KmRefreshThresholds;
use srt_runtime::packet::{DataPacket, EncryptionField, EncryptionKeyField};

include!("support/skip.rs");
include!("support/libsrt_spawn.rs");

const TEST_TIMEOUT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);
const PAYLOAD_LEN: usize = 512;
const PACKETS: u32 = 200;
const REFRESH_PERIOD: u64 = 50;
const WAVE: u32 = 50;
const WAVE_GAP: Duration = Duration::from_millis(250);
const PRE_ANNOUNCE: u64 = 5;
const SWITCHES: usize = 2;
const PASSPHRASE: &str = "0123456789abcdef";
const SEED: [u8; 32] = [0x22; 32];
const SEQ_SPACE: u32 = 1 << 31;
const LIBSRT_BADSECRET_LINE: &str = "BADSECRET";
const LIBSRT_CALLER_READY_LINE: &str = "Connecting to";
/// What `srt-live-transmit` 1.5.x prints once its SRT target is connected and
/// it starts forwarding its `udp://` source: a datagram fed before that line
/// may be read and dropped, so payload 0 would never reach the peer.
const LIBSRT_CALLER_TARGET_CONNECTED_LINE: &str = "SRT target connected";
const LIBSRT_LISTENER_TARGET_CONNECTED_LINE: &str = "Accepted SRT target connection";
const LIBSRT_LISTENER_SOURCE_CONNECTED_LINE: &str = "Accepted SRT source connection";

fn thresholds() -> KmRefreshThresholds {
    KmRefreshThresholds::new(REFRESH_PERIOD, PRE_ANNOUNCE).expect("thresholds")
}

fn io_config() -> IoConfig {
    crate::io_support::io_config().with_km_refresh_thresholds(thresholds())
}

fn crypto_config(key_len: usize) -> HandshakeConfig {
    let encryption_field = match key_len {
        16 => EncryptionField::Aes128,
        32 => EncryptionField::Aes256,
        _ => panic!("this test covers AES-128 and AES-256 only"),
    };
    crate::without_tlpktdrop()
        .with_encryption_field(encryption_field)
        .with_crypto(Some(
            CryptoConfig::new(
                PASSPHRASE.as_bytes().to_vec(),
                KeySeed::new(SEED.to_vec()).expect("seed"),
            )
            .expect("passphrase"),
        ))
        .with_latency(Duration::from_secs(5))
}

fn socket_config(key_len: usize) -> SrtSocketConfig {
    SrtSocketConfig::new(
        crypto_config(key_len),
        io_config(),
        broadcast_net::net::UdpOptions::new(),
    )
}

/// The libsrt URI options of an encrypted peer that refreshes its keys on the
/// same packet count as ours.
fn libsrt_crypto(key_len: usize) -> String {
    format!(
        "passphrase={PASSPHRASE}&pbkeylen={key_len}&kmrefreshrate={REFRESH_PERIOD}&kmpreannounce={PRE_ANNOUNCE}"
    )
}

fn payload(index: u32) -> Vec<u8> {
    let mut bytes = vec![0u8; PAYLOAD_LEN];
    bytes[..4].copy_from_slice(&index.to_be_bytes());
    for (offset, byte) in bytes.iter_mut().enumerate().skip(4) {
        *byte = index.wrapping_mul(31).wrapping_add(offset as u32) as u8;
    }
    bytes
}

fn indexes(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(PAYLOAD_LEN)
        .map(|chunk| u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

fn assert_all_packets_arrived(label: &str, bytes: &[u8]) {
    let received = indexes(bytes);
    let want: Vec<u32> = (0..PACKETS).collect();
    assert_eq!(
        received.get(..want.len()).unwrap_or(&received),
        want.as_slice(),
        "{label}: payloads lost or undecryptable across key switches"
    );
}

fn libsrt_lines(port: u16) -> Vec<String> {
    LIBSRT_STDERR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(bound, _)| *bound == port)
        .map_or_else(Vec::new, |(_, lines)| lines.clone())
}

/// `srt-live-transmit` 1.5.x writes its debug records (`HH:MM:SS.uuuuuu/<thread>...`
/// up to the end of the line) from its own threads, so one can land in the middle
/// of an application line: `Accepted SRT ` + record + `\n` + `target connection`
/// (main CI run 50430076501, #5063). Removing every record rejoins the line.
fn without_libsrt_records(text: &str) -> String {
    const STAMP: &[u8] = b"00:00:00.000000/";
    let bytes = text.as_bytes();
    let is_stamp = |at: usize| {
        bytes.len() >= at + STAMP.len()
            && STAMP.iter().zip(&bytes[at..]).all(|(shape, b)| {
                if shape.is_ascii_digit() {
                    b.is_ascii_digit()
                } else {
                    shape == b
                }
            })
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < bytes.len() {
        if is_stamp(at) {
            at = text[at..]
                .find('\n')
                .map_or(bytes.len(), |end| at + end + 1);
            continue;
        }
        let next = (at + 1..bytes.len())
            .find(|&i| is_stamp(i))
            .unwrap_or(bytes.len());
        out.push_str(&text[at..next]);
        at = next;
    }
    out
}

/// Waits until libsrt's log under `port` shows `needle`.
async fn wait_for_libsrt_line(port: u16, needle: &str) {
    let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
    while !without_libsrt_records(&libsrt_lines(port).join("\n")).contains(needle) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "libsrt never reported {needle:?}; stderr:\n{}",
            libsrt_lines(port).join("\n")
        );
        tokio::time::sleep(POLL).await;
    }
}

fn assert_no_badsecret(label: &str, port: u16) {
    let lines = libsrt_lines(port);
    let failures: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains(LIBSRT_BADSECRET_LINE))
        .collect();
    assert!(
        failures.is_empty(),
        "{label}: libsrt refused a refreshed key: {failures:?}"
    );
}

/// Which way a datagram crossed the relay.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// From the caller to the listener.
    ToListener,
    /// From the listener to the caller.
    ToCaller,
}

/// The key parity of every encrypted DATA packet seen in one direction, by
/// sequence number (a retransmission overwrites its own entry).
#[derive(Default)]
struct Parities {
    first_seq: Option<u32>,
    by_offset: BTreeMap<u32, bool>,
}

impl Parities {
    fn record(&mut self, seq: u32, odd: bool) {
        let first = *self.first_seq.get_or_insert(seq);
        self.by_offset
            .insert(seq.wrapping_sub(first) % SEQ_SPACE, odd);
    }

    /// How many times the key parity changed, in sequence order.
    fn switches(&self) -> usize {
        self.by_offset
            .values()
            .zip(self.by_offset.values().skip(1))
            .filter(|(a, b)| a != b)
            .count()
    }
}

/// A UDP relay between one SRT caller and one listener that records the key
/// parity of the encrypted DATA packets in each direction.
struct Relay {
    addr: SocketAddr,
    seen: Arc<Mutex<[Parities; 2]>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    async fn to(listener: SocketAddr) -> Relay {
        let front = TokioUdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind relay");
        let back = TokioUdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind relay upstream");
        back.connect(listener).await.expect("relay upstream");
        let addr = front.local_addr().expect("relay addr");
        let seen: Arc<Mutex<[Parities; 2]>> = Arc::default();
        let record = Arc::clone(&seen);
        let task = tokio::spawn(async move {
            let mut caller: Option<SocketAddr> = None;
            let mut from_caller = vec![0u8; 65536];
            let mut from_listener = vec![0u8; 65536];
            loop {
                tokio::select! {
                    got = front.recv_from(&mut from_caller) => {
                        let Ok((n, peer)) = got else { return };
                        caller = Some(peer);
                        Relay::inspect(&record, Way::ToListener, &from_caller[..n]);
                        let _ = back.send(&from_caller[..n]).await;
                    }
                    got = back.recv(&mut from_listener) => {
                        let Ok(n) = got else { return };
                        Relay::inspect(&record, Way::ToCaller, &from_listener[..n]);
                        if let Some(peer) = caller {
                            let _ = front.send_to(&from_listener[..n], peer).await;
                        }
                    }
                }
            }
        });
        Relay { addr, seen, task }
    }

    fn inspect(record: &Mutex<[Parities; 2]>, way: Way, datagram: &[u8]) {
        let Ok(packet) = DataPacket::parse(datagram) else {
            return;
        };
        let odd = match packet.key_flag {
            EncryptionKeyField::Even => false,
            EncryptionKeyField::Odd => true,
            _ => return,
        };
        let mut seen = record
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen[usize::from(way == Way::ToCaller)].record(packet.seq_number, odd);
    }

    fn switches(&self, way: Way) -> usize {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[usize::from(way == Way::ToCaller)]
        .switches()
    }

    fn assert_switched(&self, label: &str, way: Way) {
        let switches = self.switches(way);
        assert!(
            switches >= SWITCHES,
            "{label}: the stream switched keys only {switches} times on the wire; expected at least {SWITCHES}"
        );
    }
}

async fn recv_udp(discard: &TokioUdpSocket) -> Vec<u8> {
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + RECEIVE_TIMEOUT;
    let want = PAYLOAD_LEN * PACKETS as usize;
    let mut buf = vec![0u8; 65536];
    while out.len() < want {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, discard.recv(&mut buf)).await {
            Ok(Ok(n)) => out.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    out
}

/// Sends `PACKETS` numbered payloads over `socket` in waves.
async fn send_waves(socket: &mut SrtSocket) {
    for wave in (0..PACKETS).step_by(WAVE as usize) {
        for index in wave..wave.saturating_add(WAVE).min(PACKETS) {
            socket.send(&payload(index)).await.expect("send packet");
        }
        tokio::time::sleep(WAVE_GAP).await;
    }
}

/// Feeds numbered payloads into libsrt's `udp://` source at `source_port`
/// until `receiver` has delivered `PACKETS` of them.
async fn feed_and_receive(source_port: u16, receiver: &mut SrtSocket) -> Vec<u8> {
    let feeder = TokioUdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind feeder");
    let deadline = tokio::time::Instant::now() + RECEIVE_TIMEOUT;
    let mut received = Vec::new();
    let mut sent_index = 0u32;
    while received.len() < PAYLOAD_LEN * PACKETS as usize {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        if let Ok(sent) = feeder
            .send_to(&payload(sent_index), ("127.0.0.1", source_port))
            .await
        {
            assert_eq!(sent, PAYLOAD_LEN);
            sent_index += 1;
        }
        if let Ok(Ok(Some(bytes))) = tokio::time::timeout(POLL, receiver.recv()).await {
            assert_eq!(bytes.len(), PAYLOAD_LEN, "libsrt payload length");
            received.extend_from_slice(&bytes);
        }
    }
    received
}

async fn connect_through(relay: &Relay, key_len: usize) -> SrtSocket {
    tokio::time::timeout(
        CONNECT_TIMEOUT,
        SrtSocket::connect(relay.addr, socket_config(key_len)),
    )
    .await
    .expect("caller connect deadline")
    .expect("caller connect")
}

/// Our caller sends to a libsrt listener, which writes to a UDP sink.
async fn our_caller_sends(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let discard = TokioUdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind discard");
    let discard_port = discard.local_addr().expect("discard addr").port();
    let (child, listen_port) = spawn_libsrt_ready(&[LIBSRT_BOUND_LINE], |port| {
        vec![
            "-lfa:all".to_string(),
            format!("srt://:{port}?{}", libsrt_crypto(key_len)),
            format!("udp://127.0.0.1:{discard_port}"),
        ]
    });
    let _libsrt = KillOnDrop(child);
    let relay = Relay::to(SocketAddr::from(([127, 0, 0, 1], listen_port))).await;
    let mut caller = connect_through(&relay, key_len).await;
    wait_for_libsrt_line(listen_port, LIBSRT_LISTENER_SOURCE_CONNECTED_LINE).await;
    send_waves(&mut caller).await;
    let received = recv_udp(&discard).await;
    assert_all_packets_arrived("libsrt listener", &received);
    relay.assert_switched("our caller -> libsrt listener", Way::ToListener);
    assert_no_badsecret("our caller -> libsrt listener", listen_port);
}

/// A libsrt listener reads a UDP source and sends to our caller.
async fn our_caller_receives(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let source_port = free_udp_port();
    let (child, listen_port) =
        spawn_libsrt_ready(&[LIBSRT_UDP_SOURCE_BOUND_LINE, LIBSRT_BOUND_LINE], |port| {
            vec![
                "-lfa:all".to_string(),
                format!("-chunk:{PAYLOAD_LEN}"),
                format!("udp://127.0.0.1:{source_port}"),
                format!("srt://:{port}?{}", libsrt_crypto(key_len)),
            ]
        });
    let _libsrt = KillOnDrop(child);
    let relay = Relay::to(SocketAddr::from(([127, 0, 0, 1], listen_port))).await;
    let mut caller = connect_through(&relay, key_len).await;
    wait_for_libsrt_line(listen_port, LIBSRT_LISTENER_TARGET_CONNECTED_LINE).await;
    let received = feed_and_receive(source_port, &mut caller).await;
    assert_all_packets_arrived("our caller", &received);
    relay.assert_switched("libsrt listener -> our caller", Way::ToCaller);
    assert_no_badsecret("libsrt listener -> our caller", listen_port);
}

async fn our_listener(key_len: usize) -> (SrtListener, Relay) {
    let listener = SrtListener::bind("127.0.0.1:0", socket_config(key_len))
        .await
        .expect("bind listener");
    let bound = listener.local_addr().expect("listener addr");
    let relay = Relay::to(bound).await;
    (listener, relay)
}

async fn accept(mut listener: SrtListener) -> SrtSocket {
    tokio::time::timeout(CONNECT_TIMEOUT, listener.accept())
        .await
        .expect("accept deadline")
        .expect("accepted socket")
}

/// A libsrt caller reads a UDP source and sends to our listener.
async fn our_listener_receives(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let (listener, relay) = our_listener(key_len).await;
    let accepting = tokio::spawn(accept(listener));
    let (child, source_port) = spawn_libsrt_ready(&[LIBSRT_UDP_SOURCE_BOUND_LINE], |port| {
        vec![
            "-lfa:all".to_string(),
            format!("-chunk:{PAYLOAD_LEN}"),
            format!("udp://127.0.0.1:{port}"),
            format!("srt://{}?{}", relay.addr, libsrt_crypto(key_len)),
        ]
    });
    let _libsrt = KillOnDrop(child);
    let mut receiver = accepting.await.expect("accept task");
    wait_for_libsrt_line(source_port, LIBSRT_CALLER_TARGET_CONNECTED_LINE).await;
    let received = feed_and_receive(source_port, &mut receiver).await;
    assert_all_packets_arrived("our listener", &received);
    relay.assert_switched("libsrt caller -> our listener", Way::ToListener);
    assert_no_badsecret("libsrt caller -> our listener", source_port);
}

/// Our listener sends to a libsrt caller, which writes to a UDP sink.
async fn our_listener_sends(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let discard = TokioUdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind discard");
    let discard_port = discard.local_addr().expect("discard addr").port();
    let (listener, relay) = our_listener(key_len).await;
    let accepting = tokio::spawn(accept(listener));
    let (child, log_key) = spawn_libsrt_ready(&[LIBSRT_CALLER_READY_LINE], |_| {
        vec![
            "-lfa:all".to_string(),
            format!("srt://{}?{}", relay.addr, libsrt_crypto(key_len)),
            format!("udp://127.0.0.1:{discard_port}"),
        ]
    });
    let _libsrt = KillOnDrop(child);
    let mut sender = accepting.await.expect("accept task");
    send_waves(&mut sender).await;
    let received = recv_udp(&discard).await;
    assert_all_packets_arrived("libsrt caller", &received);
    relay.assert_switched("our listener -> libsrt caller", Way::ToCaller);
    assert_no_badsecret("our listener -> libsrt caller", log_key);
}

async fn bounded(test: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(TEST_TIMEOUT, test)
        .await
        .expect("test deadline");
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_sends_aes128() {
    bounded(our_caller_sends(16)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_sends_aes256() {
    bounded(our_caller_sends(32)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_receives_aes128() {
    bounded(our_caller_receives(16)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_receives_aes256() {
    bounded(our_caller_receives(32)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_receives_aes128() {
    bounded(our_listener_receives(16)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_receives_aes256() {
    bounded(our_listener_receives(32)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_sends_aes128() {
    bounded(our_listener_sends(16)).await;
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_sends_aes256() {
    bounded(our_listener_sends(32)).await;
}

#[test]
fn a_libsrt_record_written_mid_line_does_not_hide_the_needle() {
    let stderr = "Accepted SRT 02:28:25.599943/SRT:RcvQ:w1.N:SRT.cn: Listener managed the connection request from: 127.0.0.1:59995 result:waveahand\n\
                  target connection\n\
                  02:28:25.599092/SRT:RcvQ:w1.N:SRT.cn: PASSING request from: 127.0.0.1:59995 to agent:147003083";
    assert!(
        !stderr
            .lines()
            .any(|line| line.contains(LIBSRT_LISTENER_TARGET_CONNECTED_LINE))
    );
    assert!(without_libsrt_records(stderr).contains(LIBSRT_LISTENER_TARGET_CONNECTED_LINE));
    assert!(!without_libsrt_records(stderr).contains("PASSING"));
}
