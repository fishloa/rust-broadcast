//! libsrt key-refresh interop (issue #4994): our refreshed keys must be
//! accepted and decryptable by a real `srt-live-transmit` peer, and a real
//! peer's refreshed keys must decrypt in our own listener, across two or more
//! switches in both AES-128 and AES-256.
//!
//! Refresh is driven by packet count: the caller sets short thresholds on the
//! sides it owns, and libsrt is given the equivalent `kmrefresh` URI options.
//! Every packet carries its index, so a refused or undecryptable key shows up
//! as a missing payload rather than a merely shortened stream.
//!
//! Skips loudly without the binary, and hard-fails under
//! `SRT_REQUIRE_LIBSRT=1`.

#![cfg(all(feature = "tokio", feature = "crypto"))]

use std::net::SocketAddr;
use std::time::Duration;
use test_fixtures::process::KillOnDrop;
use tokio::net::UdpSocket as TokioUdpSocket;

use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, KeySeed};
use srt_runtime::io::{IoConfig, SrtListener, SrtSocket, SrtSocketConfig};
use srt_runtime::km_refresh::KmRefreshThresholds;
use srt_runtime::packet::EncryptionField;

include!("support/skip.rs");
include!("support/libsrt_spawn.rs");

const TEST_TIMEOUT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_TIMEOUT: Duration = Duration::from_secs(10);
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
const LIBSRT_KMREQ_LINE: &str = "processSrtMsg_KMREQ";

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
    assert_eq!(
        bytes.len(),
        PAYLOAD_LEN * PACKETS as usize,
        "{label}: short stream"
    );
    let received = indexes(bytes);
    let want: Vec<u32> = (0..PACKETS).collect();
    assert_eq!(
        received, want,
        "{label}: payloads lost or undecryptable across key switches"
    );
}

const LIBSRT_LISTENER_CONNECTED_LINE: &str = "Accepted SRT source connection";
const LIBSRT_CALLER_CONNECTED_LINE: &str = "Media path:";
const LIBSRT_BADSECRET_LINE: &str = "Rx process failure - BADSECRET";

fn libsrt_lines(port: u16) -> Vec<String> {
    LIBSRT_STDERR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(bound, _)| *bound == port)
        .map_or_else(Vec::new, |(_, lines)| lines.clone())
}

fn libsrt_lines_after(port: u16, marker: &str) -> Vec<String> {
    let lines = libsrt_lines(port);
    lines
        .iter()
        .position(|line| line.contains(marker))
        .map_or(Vec::new(), |start| lines[start + 1..].to_vec())
}

async fn wait_for_libsrt_lines(port: u16, needle: &str, marker: &str, min: usize) -> usize {
    let deadline = tokio::time::Instant::now() + LOG_TIMEOUT;
    loop {
        let count = libsrt_lines_after(port, marker)
            .iter()
            .filter(|line| line.contains(needle))
            .count();
        if count >= min || tokio::time::Instant::now() >= deadline {
            return count;
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn recv_exact(discard: &TokioUdpSocket) -> Vec<u8> {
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

fn spawn_libsrt_listener(discard_port: u16, passphrase: &str, key_len: usize) -> (KillOnDrop, u16) {
    let (child, port) = spawn_libsrt_ready(&[LIBSRT_BOUND_LINE], |port| {
        vec![
            "-lfa:all".to_string(),
            format!("srt://:{port}?passphrase={passphrase}&pbkeylen={key_len}"),
            format!("udp://127.0.0.1:{discard_port}"),
        ]
    });
    (KillOnDrop(child), port)
}

async fn our_caller_to_libsrt_listener(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let discard = TokioUdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind discard");
    let discard_port = discard.local_addr().expect("discard addr").port();
    let (_libsrt, listen_port) = spawn_libsrt_listener(discard_port, PASSPHRASE, key_len);
    let mut caller = tokio::time::timeout(
        CONNECT_TIMEOUT,
        SrtSocket::connect(
            SocketAddr::from(([127, 0, 0, 1], listen_port)),
            socket_config(key_len),
        ),
    )
    .await
    .expect("caller connect deadline")
    .expect("caller connect");
    for wave in (0..PACKETS).step_by(WAVE as usize) {
        for index in wave..wave.saturating_add(WAVE).min(PACKETS) {
            caller.send(&payload(index)).await.expect("send packet");
        }
        tokio::time::sleep(WAVE_GAP).await;
    }
    let received = recv_exact(&discard).await;
    let kmreqs = wait_for_libsrt_lines(
        listen_port,
        LIBSRT_KMREQ_LINE,
        LIBSRT_LISTENER_CONNECTED_LINE,
        SWITCHES,
    )
    .await;
    assert_all_packets_arrived("libsrt listener", &received);
    let failures = libsrt_lines_after(listen_port, LIBSRT_LISTENER_CONNECTED_LINE)
        .iter()
        .filter(|line| line.contains(LIBSRT_BADSECRET_LINE))
        .count();
    assert_eq!(failures, 0, "libsrt refused a refreshed key as BADSECRET");
    assert!(
        kmreqs >= SWITCHES,
        "libsrt handled only {kmreqs} refreshed KMREQs; expected at least {SWITCHES} key switches"
    );
}

async fn libsrt_caller_to_our_listener(key_len: usize) {
    skip_unless_tools!("srt-live-transmit" => "-version");
    let mut listener = SrtListener::bind("127.0.0.1:0", socket_config(key_len))
        .await
        .expect("bind listener");
    let bound = listener.local_addr().expect("listener addr");
    let accept = tokio::spawn(async move { listener.accept().await });
    let (caller, source_port) = spawn_libsrt_ready(&[LIBSRT_UDP_SOURCE_BOUND_LINE], |port| {
        vec![
            "-lfa:all".to_string(),
            format!("-chunk:{PAYLOAD_LEN}"),
            format!("udp://127.0.0.1:{port}"),
            format!(
                "srt://127.0.0.1:{}?passphrase={}&pbkeylen={}&kmrefresh={}&kmpreannounce={}",
                bound.port(),
                PASSPHRASE,
                key_len,
                REFRESH_PERIOD,
                PRE_ANNOUNCE,
            ),
        ]
    });
    let _caller = KillOnDrop(caller);
    let mut receiver = tokio::time::timeout(CONNECT_TIMEOUT, accept)
        .await
        .expect("accept deadline")
        .expect("accept")
        .expect("accepted socket");
    let feeder = TokioUdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind feeder");
    let deadline = tokio::time::Instant::now() + RECEIVE_TIMEOUT;
    let mut received: Vec<Vec<u8>> = Vec::new();
    let mut sent_index = 0u32;
    while received.len() < PACKETS as usize {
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
            received.push(bytes.to_vec());
        }
    }
    let flat: Vec<u8> = received.into_iter().flatten().collect();
    assert_all_packets_arrived("our listener", &flat);
    for wave in (0..PACKETS).step_by(WAVE as usize) {
        for index in wave..wave.saturating_add(WAVE).min(PACKETS) {
            receiver
                .send(&payload(index))
                .await
                .expect("listener sends to libsrt caller");
        }
        tokio::time::sleep(WAVE_GAP).await;
    }
    let kmreqs = wait_for_libsrt_lines(
        source_port,
        LIBSRT_KMREQ_LINE,
        LIBSRT_CALLER_CONNECTED_LINE,
        SWITCHES,
    )
    .await;
    assert!(
        kmreqs >= SWITCHES,
        "libsrt handled only {kmreqs} refreshed KMREQs from our listener; expected at least {SWITCHES} key switches"
    );
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_aes128() {
    tokio::time::timeout(TEST_TIMEOUT, our_caller_to_libsrt_listener(16))
        .await
        .expect("test deadline");
}

#[tokio::test]
async fn libsrt_key_refresh_our_caller_aes256() {
    tokio::time::timeout(TEST_TIMEOUT, our_caller_to_libsrt_listener(32))
        .await
        .expect("test deadline");
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_aes128() {
    tokio::time::timeout(TEST_TIMEOUT, libsrt_caller_to_our_listener(16))
        .await
        .expect("test deadline");
}

#[tokio::test]
async fn libsrt_key_refresh_our_listener_aes256() {
    tokio::time::timeout(TEST_TIMEOUT, libsrt_caller_to_our_listener(32))
        .await
        .expect("test deadline");
}
