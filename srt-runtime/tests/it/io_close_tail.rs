//! A clean close loses nothing the receiver had already acknowledged (#5187):
//! the packets still waiting for their play time are delivered after SHUTDOWN.

#![cfg(feature = "tokio")]

use core::time::Duration;

use srt_runtime::io::{SrtListener, SrtSocket, SrtSocketConfig};

const PAYLOADS: u32 = 200;
const LATENCY: Duration = Duration::from_millis(500);

fn config() -> SrtSocketConfig {
    SrtSocketConfig::new(
        crate::io_support::patient_handshake().with_latency(LATENCY),
        crate::io_support::io_config(),
        broadcast_net::net::UdpOptions::new(),
    )
}

#[tokio::test]
async fn every_payload_sent_before_a_clean_close_is_received() {
    let mut listener = SrtListener::bind("127.0.0.1:0", config())
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    let accept = tokio::spawn(async move { listener.accept().await.expect("accept") });
    let mut caller = SrtSocket::connect(addr, config()).await.expect("connect");
    let mut receiver = accept.await.expect("join");

    for i in 0..PAYLOADS {
        caller.send(&i.to_be_bytes()).await.expect("send");
    }
    assert_eq!(caller.close().await.expect("close"), None);

    let mut received = Vec::new();
    while let Some(payload) = receiver.recv().await.expect("recv") {
        received.push(u32::from_be_bytes(payload[..].try_into().expect("4 bytes")));
    }
    assert_eq!(received, (0..PAYLOADS).collect::<Vec<_>>());
    assert!(receiver.next_damage().is_none());
    assert_eq!(receiver.stats().too_late_dropped, 0);
    assert!(receiver.send(b"late").await.is_err(), "the peer has left");
}
