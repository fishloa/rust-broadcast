//! Damage reporting through the tokio adapter: a run of packets the peer never
//! delivers is skipped by TSBPD (TLPKTDROP), the application learns what it
//! lost, and the caller's policy decides whether the connection survives it.
//!
//! Real loopback UDP through a relay that drops every attempt at a chosen
//! sequence run (the original and every retransmission), so TSBPD has no
//! choice but to skip the gap; every test is wrapped in a timeout so a
//! regression fails fast instead of hanging.

#![cfg(feature = "tokio")]

use core::time::Duration;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use broadcast_core::damage::{DamageKind, DamagePolicy, Severity};
use srt_runtime::io::{SrtEvent, SrtListener, SrtSocket, SrtSocketConfig};
use srt_runtime::packet::SrtPacket;

const NUM_PAYLOADS: usize = 40;
/// The run of sequence offsets, relative to the first DATA packet, that the
/// relay never forwards.
const DROPPED_RUN: core::ops::Range<usize> = 10..14;
const TEST_TIMEOUT: Duration = Duration::from_secs(180);
/// TSBPD latency: the gap is skipped one latency after it opens, and any other
/// packet a stalled host delivers later than that is dropped as well, which
/// would add a report and leave the test waiting for a payload that is gone.
const LATENCY_MS: u64 = 1_000;

/// A relay that drops the whole `DROPPED_RUN` (first transmissions and every
/// retransmission) and forwards everything else both ways.
async fn run_relay(
    client_side: tokio::net::UdpSocket,
    server_side: tokio::net::UdpSocket,
    listener_addr: SocketAddr,
    base_seq: Arc<Mutex<Option<u32>>>,
) {
    let mut caller_addr: Option<SocketAddr> = None;
    let mut from_caller = [0u8; 2048];
    let mut from_listener = [0u8; 2048];
    loop {
        tokio::select! {
            res = client_side.recv_from(&mut from_caller) => {
                let Ok((len, src)) = res else { break };
                caller_addr = Some(src);
                let bytes = &from_caller[..len];
                let drop = match SrtPacket::parse(bytes) {
                    Ok(SrtPacket::Data(d)) => {
                        let mut base = base_seq.lock().expect("base seq");
                        let base = *base.get_or_insert(d.seq_number);
                        let idx = d.seq_number.wrapping_sub(base) as usize;
                        DROPPED_RUN.contains(&idx)
                    }
                    _ => false,
                };
                if drop {
                    continue;
                }
                let _ = server_side.send_to(bytes, listener_addr).await;
            }
            res = server_side.recv_from(&mut from_listener) => {
                let Ok((len, _src)) = res else { break };
                if let Some(caller) = caller_addr {
                    let _ = client_side.send_to(&from_listener[..len], caller).await;
                }
            }
        }
    }
}

struct Rig {
    caller: SrtSocket,
    receiver: SrtSocket,
    relay: tokio::task::JoinHandle<()>,
    base_seq: Arc<Mutex<Option<u32>>>,
}

/// A handshake budget derived from the protocol's retransmit cadence: the
/// caller keeps retransmitting for as long as the I/O budget allows, so a
/// loaded host cannot exhaust the fixed twelve-retry test default.
fn patient_handshake() -> srt_runtime::handshake_sm::HandshakeConfig {
    crate::io_support::patient_handshake().with_latency(Duration::from_millis(LATENCY_MS))
}

async fn connect(policy: DamagePolicy) -> Rig {
    let listener_bind: SocketAddr = "127.0.0.1:0".parse().expect("addr");
    let listener_config = SrtSocketConfig::new(
        patient_handshake(),
        crate::io_support::io_config(),
        broadcast_net::net::UdpOptions::new(),
    )
    .with_damage_policy(policy);
    let mut listener = SrtListener::bind(listener_bind, listener_config)
        .await
        .expect("listener bind");
    let listener_addr = listener.local_addr().expect("listener addr");

    let client_side = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("relay client bind");
    let relay_addr = client_side.local_addr().expect("relay addr");
    let server_side = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("relay server bind");
    let base_seq = Arc::new(Mutex::new(None));
    let relay = tokio::spawn(run_relay(
        client_side,
        server_side,
        listener_addr,
        Arc::clone(&base_seq),
    ));

    let accept = tokio::spawn(async move { listener.accept().await.expect("accept") });
    let caller_config = SrtSocketConfig::new(
        patient_handshake(),
        crate::io_support::io_config(),
        broadcast_net::net::UdpOptions::new(),
    );
    let caller = SrtSocket::connect(relay_addr, caller_config)
        .await
        .expect("caller connect");
    let receiver = accept.await.expect("join accept");
    Rig {
        caller,
        receiver,
        relay,
        base_seq,
    }
}

fn payload(i: usize) -> Vec<u8> {
    (0..40).map(|j| (i as u8).wrapping_add(j as u8)).collect()
}

#[tokio::test]
async fn a_skipped_packet_run_reaches_the_player_as_one_report_and_playback_continues() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let mut rig = connect(DamagePolicy::default()).await;
        let send = tokio::spawn(async move {
            let mut tick =
                tokio::time::interval(Duration::from_millis(LATENCY_MS / NUM_PAYLOADS as u64));
            for i in 0..NUM_PAYLOADS {
                tick.tick().await;
                rig.caller.send(&payload(i)).await.expect("send");
            }
            rig
        });
        // The receiver keeps reading while the sender runs, exactly as a
        // player does.
        let mut rig = send.await.expect("join sender");
        let mut received = Vec::new();
        let mut after_gap: Option<usize> = None;
        while after_gap.is_none() {
            match rig.receiver.recv_event().await.expect("recv") {
                Some(SrtEvent::Payload(bytes)) => {
                    let index = usize::from(bytes[0]);
                    assert!(
                        !DROPPED_RUN.contains(&index),
                        "a payload the relay never forwarded was delivered: {index}"
                    );
                    if DROPPED_RUN.end <= index {
                        after_gap = Some(index);
                    }
                    received.push(SrtEvent::Payload(bytes));
                }
                Some(event @ SrtEvent::Damage(_)) => received.push(event),
                Some(other) => panic!("unexpected event: {other:?}"),
                None => break,
            }
        }
        rig.relay.abort();
        let given_up = rig.receiver.stats().too_late_dropped;
        let base = rig
            .base_seq
            .lock()
            .expect("base seq")
            .expect("the relay saw the first data packet");
        let in_dropped_run = |ordinal: u64| {
            DROPPED_RUN
                .clone()
                .map(|offset| u64::from(base.wrapping_add(offset as u32)))
                .any(|candidate| candidate == ordinal)
        };
        let damages: Vec<_> = received
            .iter()
            .filter_map(|event| match event {
                SrtEvent::Damage(damage) => Some(damage),
                _ => None,
            })
            .collect();
        let run_reports: Vec<_> = damages
            .iter()
            .filter(|damage| damage.location().ordinal().is_some_and(in_dropped_run))
            .collect();
        let run_reports_before_gap = received
            .iter()
            .take_while(|event| match event {
                SrtEvent::Payload(bytes) => usize::from(bytes[0]) < DROPPED_RUN.end,
                _ => true,
            })
            .filter(|event| match event {
                SrtEvent::Damage(damage) => damage.location().ordinal().is_some_and(in_dropped_run),
                _ => false,
            })
            .count();

        assert_eq!(
            run_reports.len(),
            1,
            "the skipped run is one report, not one per packet: {run_reports:?}"
        );
        assert_eq!(
            run_reports_before_gap, 1,
            "the report for the gap must come before the first payload past it"
        );
        for damage in &damages {
            assert_eq!(damage.kind(), DamageKind::MediaUnitDropped);
            assert_eq!(damage.severity(), Severity::Degraded);
            assert!(
                damage.location().ordinal().is_some(),
                "the report names the run"
            );
        }
        assert!(
            after_gap.is_some_and(|index| index >= DROPPED_RUN.end),
            "playback continued past the skipped run: {after_gap:?}"
        );
        if given_up == DROPPED_RUN.len() as u64 {
            assert_eq!(
                damages.len(),
                1,
                "a session with no other losses has no other reports: {damages:?}"
            );
            assert_eq!(
                after_gap,
                Some(DROPPED_RUN.end),
                "the first payload past the run arrived right after it"
            );
        }
    })
    .await
    .expect("the lossy session must finish within the timeout");
}

#[tokio::test]
async fn the_fail_policy_ends_the_same_session_with_the_same_report() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let rig = connect(DamagePolicy::default().fail_on(Severity::Degraded)).await;
        let mut caller = rig.caller;
        let mut receiver = rig.receiver;
        let relay = rig.relay;
        let stop = tokio::spawn(async move {
            for i in 0..NUM_PAYLOADS {
                if caller.send(&payload(i)).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            caller
        });
        let error = loop {
            match receiver.recv_event().await {
                Ok(Some(_)) => {}
                Ok(None) => panic!("the connection ended without reporting the loss"),
                Err(error) => break error,
            }
        };
        relay.abort();
        let _caller = stop.await.expect("join sender");
        let srt_runtime::Error::Damage(damage_error) = error else {
            panic!("expected the policy stop, got {error}");
        };
        assert_eq!(damage_error.damage().kind(), DamageKind::MediaUnitDropped);
        assert_eq!(damage_error.damage().severity(), Severity::Degraded);
    })
    .await
    .expect("the failing session must finish within the timeout");
}

/// The relay never drops here: whatever the receiver does not deliver is a
/// packet its own scheduler gave up on after the host stalled it past the
/// latency, counted in its statistics and reported; with no such stall a clean
/// run reports nothing and delivers every payload.
#[tokio::test]
async fn a_clean_session_reports_nothing() {
    let mut clean = connect_clean().await;
    let outcome = tokio::time::timeout(TEST_TIMEOUT, async {
        let mut tick =
            tokio::time::interval(Duration::from_millis(LATENCY_MS / NUM_PAYLOADS as u64));
        for i in 0..NUM_PAYLOADS {
            tick.tick().await;
            clean.caller.send(&payload(i)).await.expect("send");
        }
        let mut got = 0usize;
        let mut reports = 0usize;
        while (got as u64).saturating_add(clean.receiver.stats().too_late_dropped)
            < NUM_PAYLOADS as u64
        {
            match clean.receiver.recv_event().await.expect("recv") {
                Some(SrtEvent::Payload(_)) => got = got.saturating_add(1),
                Some(SrtEvent::Damage(_)) => reports = reports.saturating_add(1),
                Some(other) => panic!("unexpected event: {other:?}"),
                None => break,
            }
        }
        (got, reports)
    })
    .await;
    clean.relay.abort();
    let (got, reports) = outcome.unwrap_or_else(|_| {
        panic!(
            "the clean session did not finish within the timeout; caller {:?}, receiver {:?}",
            clean.caller.stats(),
            clean.receiver.stats()
        )
    });
    let given_up = clean.receiver.stats().too_late_dropped;
    assert_eq!(
        got as u64 + given_up,
        NUM_PAYLOADS as u64,
        "every payload is delivered or counted as given up"
    );
    if given_up == 0 {
        assert_eq!(reports, 0, "a clean session reported damage");
    }
}

/// A rig whose relay forwards every datagram.
async fn connect_clean() -> Rig {
    let listener_bind: SocketAddr = "127.0.0.1:0".parse().expect("addr");
    let clean_handshake =
        crate::io_support::patient_handshake().with_flags(crate::without_tlpktdrop().flags);
    let listener_config = SrtSocketConfig::new(
        clean_handshake.clone(),
        crate::io_support::io_config(),
        broadcast_net::net::UdpOptions::new(),
    );
    let mut listener = SrtListener::bind(listener_bind, listener_config)
        .await
        .expect("listener bind");
    let listener_addr = listener.local_addr().expect("listener addr");
    let client_side = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("relay client bind");
    let relay_addr = client_side.local_addr().expect("relay addr");
    let server_side = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("relay server bind");
    let relay = tokio::spawn(async move {
        let mut caller_addr: Option<SocketAddr> = None;
        let mut a = [0u8; 2048];
        let mut b = [0u8; 2048];
        loop {
            tokio::select! {
                r = client_side.recv_from(&mut a) => {
                    let Ok((len, src)) = r else { break };
                    caller_addr = Some(src);
                    let _ = server_side.send_to(&a[..len], listener_addr).await;
                }
                r = server_side.recv_from(&mut b) => {
                    let Ok((len, _)) = r else { break };
                    if let Some(c) = caller_addr {
                        let _ = client_side.send_to(&b[..len], c).await;
                    }
                }
            }
        }
    });
    let accept = tokio::spawn(async move { listener.accept().await.expect("accept") });
    let caller = SrtSocket::connect(
        relay_addr,
        SrtSocketConfig::new(
            clean_handshake,
            crate::io_support::io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("caller connect");
    let receiver = accept.await.expect("join accept");
    Rig {
        caller,
        receiver,
        relay,
        base_seq: Arc::new(Mutex::new(None)),
    }
}
