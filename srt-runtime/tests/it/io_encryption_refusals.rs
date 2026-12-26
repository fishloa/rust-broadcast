//! What a tokio listener tells its host about the callers it refuses over encryption, and what an
//! encrypted connection does with a DATA packet somebody sent in the clear (issue #5248).

#![cfg(all(feature = "tokio", feature = "crypto"))]

use std::net::SocketAddr;
use std::time::Duration;

use srt_runtime::Error;
use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, KeySeed, RejectionReason};
use srt_runtime::io::{IoConfig, ListenerRefusals, SrtEvent, SrtListener, SrtSocket};
use srt_runtime::packet::{DataPacket, EncryptionField, EncryptionKeyField};
use tokio::net::UdpSocket;

const GUARD: Duration = Duration::from_secs(30);
const PASSPHRASE: &str = "the right passphrase";
const LOOPBACK: &str = "127.0.0.1:0";
const PAYLOADS: u8 = 20;

fn socket(passphrase: Option<&str>, io: IoConfig) -> srt_runtime::io::SrtSocketConfig {
    let clear: HandshakeConfig = crate::io_support::patient_handshake();
    let handshake = match passphrase {
        None => clear,
        Some(passphrase) => clear
            .with_encryption_field(EncryptionField::Aes256)
            .with_crypto(Some(
                CryptoConfig::new(
                    passphrase.as_bytes().to_vec(),
                    KeySeed::new(vec![0x31; 32]).expect("seed"),
                )
                .expect("passphrase"),
            )),
    };
    srt_runtime::io::SrtSocketConfig::new(handshake, io, broadcast_net::net::UdpOptions::new())
}

async fn refused(
    listener: Option<&str>,
    caller: Option<&str>,
) -> (RejectionReason, ListenerRefusals) {
    let io = crate::io_support::io_config();
    let listener = SrtListener::bind(LOOPBACK, socket(listener, io))
        .await
        .expect("bind");
    let mut refusals = listener.refusals();
    assert_eq!(*refusals.borrow_and_update(), ListenerRefusals::default());
    let addr = listener.local_addr().expect("address");
    let reason = match SrtSocket::connect(addr, socket(caller, io)).await {
        Err(Error::Rejected(reason)) => reason,
        other => panic!("not a refusal: {other:?}"),
    };
    tokio::time::timeout(GUARD, refusals.changed())
        .await
        .expect("told")
        .expect("the listener is there");
    let seen = *refusals.borrow_and_update();
    drop(listener);
    tokio::time::timeout(GUARD, async { while refusals.changed().await.is_ok() {} })
        .await
        .expect("the end of the listener ends the wait");
    (reason, seen)
}

#[tokio::test]
async fn a_listener_tells_why_it_refused_a_caller() {
    let (reason, seen) = refused(Some(PASSPHRASE), None).await;
    assert_eq!(reason, RejectionReason::Unsecure);
    assert!(seen.unsecure > 0 && seen.mismatched == 0, "{seen:?}");
    assert!(seen.last_peer.is_some_and(|peer| peer.ip().is_loopback()));

    let (reason, seen) = refused(Some(PASSPHRASE), Some("another passphrase")).await;
    assert_eq!(reason, RejectionReason::BadSecret);
    assert!(seen.mismatched > 0 && seen.unsecure == 0, "{seen:?}");

    let (reason, seen) = refused(None, Some(PASSPHRASE)).await;
    assert_eq!(reason, RejectionReason::Unsecure);
    assert!(seen.unsecure > 0 && seen.mismatched == 0, "{seen:?}");
}

/// Forwards between one caller and `listener`, with every DATA packet of the caller marked as sent
/// in the clear.
async fn clearing_relay(listener: SocketAddr) -> SocketAddr {
    let front = UdpSocket::bind(LOOPBACK).await.expect("bind");
    let back = UdpSocket::bind(LOOPBACK).await.expect("bind");
    back.connect(listener).await.expect("connect");
    let addr = front.local_addr().expect("address");
    tokio::spawn(async move {
        let mut caller = None;
        let (mut up, mut down) = (vec![0u8; 2048], vec![0u8; 2048]);
        loop {
            tokio::select! {
                got = front.recv_from(&mut up) => {
                    let Ok((n, from)) = got else { return };
                    caller = Some(from);
                    let forged = DataPacket::parse(&up[..n]).ok().map(|mut packet| {
                        packet.key_flag = EncryptionKeyField::NotEncrypted;
                        let mut bytes = vec![0; packet.serialized_len()];
                        packet.serialize_into(&mut bytes).expect("serialize");
                        bytes
                    });
                    let _ = back.send(forged.as_deref().unwrap_or(&up[..n])).await;
                }
                got = back.recv(&mut down) => {
                    let Ok(n) = got else { return };
                    if let Some(caller) = caller {
                        let _ = front.send_to(&down[..n], caller).await;
                    }
                }
            }
        }
    });
    addr
}

async fn cleartext_delivered(io: IoConfig) -> (usize, usize) {
    let mut listener = SrtListener::bind(LOOPBACK, socket(Some(PASSPHRASE), io))
        .await
        .expect("bind");
    let relay = clearing_relay(listener.local_addr().expect("address")).await;
    let accepting = tokio::spawn(async move { listener.accept().await });
    let mut caller = SrtSocket::connect(relay, socket(Some(PASSPHRASE), io))
        .await
        .expect("connect");
    let mut accepted = accepting.await.expect("join").expect("accept");
    for n in 0..PAYLOADS {
        caller.send(&[n; 188]).await.expect("send");
    }
    let (mut payloads, mut damage) = (0, 0);
    while payloads < usize::from(PAYLOADS) && damage == 0 {
        match tokio::time::timeout(GUARD, accepted.recv_event())
            .await
            .expect("an event")
        {
            Ok(Some(SrtEvent::Payload(_))) => payloads += 1,
            Ok(Some(SrtEvent::Damage(_))) => damage += 1,
            other => panic!("the connection ended: {other:?}"),
        }
    }
    (payloads, damage)
}

#[tokio::test]
async fn an_encrypted_connection_can_refuse_cleartext() {
    let io = crate::io_support::io_config();
    assert_eq!(cleartext_delivered(io).await, (usize::from(PAYLOADS), 0));
    let (payloads, damage) = cleartext_delivered(io.with_cleartext_refused()).await;
    assert_eq!(payloads, 0, "a forged packet was delivered");
    assert!(damage > 0, "and nobody was told");
}
