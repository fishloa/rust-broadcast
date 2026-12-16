//! One reusable configuration never repeats a connection's key material on the wire (issue
//! #4973): the real tokio caller socket, listener and rendezvous paths each connect twice over
//! loopback with one `HandshakeConfig`, through a relay that records every datagram, and the
//! `(Salt, wrapped SEK)` of the Key Material each connection sends must differ. A repeated pair
//! would repeat the AES-CTR keystream (`draft-sharabayko-srt-01` §6.2.2).

#![cfg(all(feature = "tokio", feature = "crypto"))]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, KeySeed};
use srt_runtime::io::{SrtListener, SrtSocket, SrtSocketConfig};
use srt_runtime::packet::{ControlPacket, EncryptionField, ExtensionType, SrtPacket};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

const TEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The `(Salt, wrapped SEK)` of one Key Material message, and whether it was a request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenKm {
    request: bool,
    salt: Vec<u8>,
    wrapped: Vec<u8>,
}

fn config() -> HandshakeConfig {
    crate::io_support::patient_handshake()
        .with_encryption_field(EncryptionField::Aes128)
        .with_crypto(Some(
            CryptoConfig::new(
                b"one config, many connections".to_vec(),
                KeySeed::new(vec![0x6B; 32]).expect("seed"),
            )
            .expect("passphrase"),
        ))
}

fn socket_config() -> SrtSocketConfig {
    SrtSocketConfig::new(
        config(),
        crate::io_support::io_config(),
        broadcast_net::net::UdpOptions::new(),
    )
}

/// Every Key Material extension (KMREQ or KMRSP) a recorded datagram carries.
fn key_material(datagrams: &[Vec<u8>]) -> Vec<SeenKm> {
    let mut seen = Vec::new();
    for datagram in datagrams {
        let Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) = SrtPacket::parse(datagram)
        else {
            continue;
        };
        for block in hp.extensions.iter() {
            let request = match block.ext_type {
                ExtensionType::KmReq => true,
                ExtensionType::KmRsp => false,
                _ => continue,
            };
            let km = block.as_key_material().expect("parseable key material");
            let entry = SeenKm {
                request,
                salt: km.salt.to_vec(),
                wrapped: km.x_sek.to_vec(),
            };
            if !seen.contains(&entry) {
                seen.push(entry);
            }
        }
    }
    seen
}

/// Every datagram a relay forwarded, in either direction.
type Recording = Arc<Mutex<Vec<Vec<u8>>>>;

/// A UDP relay between a `front` peer and a `back` peer, recording every datagram it forwards.
/// The front peer is learned from its first datagram unless named; the back peer is named.
fn relay(
    front: UdpSocket,
    back: UdpSocket,
    front_peer: Option<SocketAddr>,
    back_peer: SocketAddr,
) -> (Recording, JoinHandle<()>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let task_log = Arc::clone(&log);
    let task = tokio::spawn(async move {
        let mut front_peer = front_peer;
        let mut from_front = vec![0u8; 65536];
        let mut from_back = vec![0u8; 65536];
        loop {
            tokio::select! {
                received = front.recv_from(&mut from_front) => {
                    let Ok((n, src)) = received else { return };
                    front_peer.get_or_insert(src);
                    task_log.lock().unwrap().push(from_front[..n].to_vec());
                    let _ = back.send_to(&from_front[..n], back_peer).await;
                }
                received = back.recv_from(&mut from_back) => {
                    let Ok((n, _)) = received else { return };
                    task_log.lock().unwrap().push(from_back[..n].to_vec());
                    if let Some(peer) = front_peer {
                        let _ = front.send_to(&from_back[..n], peer).await;
                    }
                }
            }
        }
    });
    (log, task)
}

async fn loopback() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").await.expect("bind")
}

/// The Key Material one caller-to-listener connection put on the wire.
async fn caller_to_listener(listener: &mut SrtListener) -> Vec<SeenKm> {
    let listener_addr = listener.local_addr().expect("listener address");
    let front = loopback().await;
    let front_addr = front.local_addr().expect("relay address");
    let (log, task) = relay(front, loopback().await, None, listener_addr);
    let (caller, accepted) = tokio::join!(
        SrtSocket::connect(front_addr, socket_config()),
        listener.accept()
    );
    let mut caller = caller.expect("caller connects");
    let mut accepted = accepted.expect("listener accepts");
    let _ = caller.close().await;
    let _ = accepted.close().await;
    task.abort();
    let datagrams = log.lock().unwrap().clone();
    key_material(&datagrams)
}

/// The tokio caller socket and the tokio listener, one configuration each, two connections: the
/// caller's KMREQ and the listener's KMRSP differ between them.
#[tokio::test]
async fn caller_and_listener_send_fresh_key_material_per_connection() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let mut listener = SrtListener::bind(
            "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
            socket_config(),
        )
        .await
        .expect("bind listener");
        let first = caller_to_listener(&mut listener).await;
        let second = caller_to_listener(&mut listener).await;
        for (label, request) in [("KMREQ (caller)", true), ("KMRSP (listener)", false)] {
            let a: Vec<_> = first.iter().filter(|km| km.request == request).collect();
            let b: Vec<_> = second.iter().filter(|km| km.request == request).collect();
            assert_eq!(a.len(), 1, "{label} of the first connection: {first:?}");
            assert_eq!(b.len(), 1, "{label} of the second connection: {second:?}");
            assert_ne!(
                a[0].salt, b[0].salt,
                "{label}: two connections share a Salt"
            );
            assert_ne!(
                a[0].wrapped, b[0].wrapped,
                "{label}: two connections share a wrapped SEK"
            );
        }
    })
    .await
    .expect("test timed out");
}

/// The Key Material one rendezvous between two tokio peers put on the wire.
async fn rendezvous_pair() -> Vec<SeenKm> {
    let peer_a = loopback().await;
    let peer_b = loopback().await;
    let a_addr = peer_a.local_addr().expect("peer A address");
    let b_addr = peer_b.local_addr().expect("peer B address");
    let facing_a = loopback().await;
    let facing_b = loopback().await;
    let facing_a_addr = facing_a.local_addr().expect("relay address");
    let facing_b_addr = facing_b.local_addr().expect("relay address");
    let (log, task) = relay(facing_a, facing_b, Some(a_addr), b_addr);
    let (a, b) = tokio::join!(
        SrtSocket::rendezvous_from_socket(peer_a, facing_a_addr, socket_config()),
        SrtSocket::rendezvous_from_socket(peer_b, facing_b_addr, socket_config()),
    );
    let mut a = a.expect("peer A connects");
    let mut b = b.expect("peer B connects");
    let _ = a.close().await;
    let _ = b.close().await;
    task.abort();
    let datagrams = log.lock().unwrap().clone();
    key_material(&datagrams)
}

/// Two tokio rendezvous peers, one configuration, two connections: the initiator's KMREQ differs
/// between them.
#[tokio::test]
async fn rendezvous_sends_fresh_key_material_per_connection() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let first = rendezvous_pair().await;
        let second = rendezvous_pair().await;
        let a: Vec<_> = first.iter().filter(|km| km.request).collect();
        let b: Vec<_> = second.iter().filter(|km| km.request).collect();
        assert_eq!(a.len(), 1, "one KMREQ in the first rendezvous: {first:?}");
        assert_eq!(b.len(), 1, "one KMREQ in the second rendezvous: {second:?}");
        assert_ne!(a[0].salt, b[0].salt, "two rendezvous share a Salt");
        assert_ne!(
            a[0].wrapped, b[0].wrapped,
            "two rendezvous share a wrapped SEK"
        );
    })
    .await
    .expect("test timed out");
}
