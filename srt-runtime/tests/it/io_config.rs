#![cfg(feature = "tokio")]

use std::time::Duration;

use srt_runtime::io::{SrtListener, SrtSocket};

/// A non-default `max_datagram` is honoured end to end, and `recv` hands out `Bytes`.
#[tokio::test]
async fn a_custom_max_datagram_connection_round_trips_a_payload() {
    let io = crate::io_support::io_config().with_max_datagram(9000); // jumbo-frame path
    let mut listener = SrtListener::bind(
        "127.0.0.1:0",
        crate::io_support::socket_config().with_io(io),
    )
    .await
    .unwrap();
    let addr = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.map(|s| (listener, s)) });
    let mut caller = SrtSocket::connect(addr, crate::io_support::socket_config().with_io(io))
        .await
        .unwrap();
    let (_listener, mut accepted) = tokio::time::timeout(Duration::from_secs(10), accept)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    caller
        .send(b"hello over a custom datagram size")
        .await
        .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), accepted.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let got: bytes::Bytes = got;
    assert_eq!(&got[..], b"hello over a custom datagram size");
    assert_eq!(accepted.stats().rx_oversize, 0);
}

const PACED_PAYLOAD_LEN: usize = 1000;
const PACED_PAYLOADS: u32 = 20;
const PACED_BYTES_PER_SEC: u64 = 20_000;
const PACED_LATENCY: Duration = Duration::from_millis(20);

/// The virtual time a receiver takes to hold [`PACED_PAYLOADS`] payloads handed to a sender
/// whose connection is configured with `max_bw`.
async fn time_to_deliver_a_burst(max_bw: srt_runtime::livecc::MaxBwConfig) -> Duration {
    let mut io = crate::io_support::io_config();
    io.max_bw = max_bw;
    let socket = || {
        srt_runtime::io::SrtSocketConfig::new(
            crate::without_tlpktdrop().with_latency(PACED_LATENCY),
            io.clone(),
            broadcast_net::net::UdpOptions::new(),
        )
    };
    let mut listener = SrtListener::bind("127.0.0.1:0", socket()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.map(|s| (listener, s)) });
    let mut caller = SrtSocket::connect(addr, socket()).await.unwrap();
    let (_listener, mut accepted) = accept.await.unwrap().unwrap();
    let started = tokio::time::Instant::now();
    for _ in 0..PACED_PAYLOADS {
        caller.send(&[0x47; PACED_PAYLOAD_LEN]).await.unwrap();
    }
    for _ in 0..PACED_PAYLOADS {
        accepted.recv().await.unwrap().unwrap();
    }
    started.elapsed()
}

/// A `max_bw` in the connection's [`IoConfig`](srt_runtime::io::IoConfig) is the rate the link
/// paces its DATA packets to: a burst under 20 kB/s takes at least what its bytes need at that
/// rate, and the same burst at the default rate takes less.
#[tokio::test(start_paused = true)]
async fn the_callers_max_bw_paces_the_link() {
    let floor = Duration::from_secs(u64::from(PACED_PAYLOADS - 1) * PACED_PAYLOAD_LEN as u64)
        / u32::try_from(PACED_BYTES_PER_SEC).unwrap();
    let paced =
        time_to_deliver_a_burst(srt_runtime::livecc::MaxBwConfig::Set(PACED_BYTES_PER_SEC)).await;
    let fast = time_to_deliver_a_burst(srt_runtime::livecc::MaxBwConfig::Set(125_000_000)).await;
    assert!(
        paced >= floor,
        "{PACED_PAYLOADS} payloads under {PACED_BYTES_PER_SEC} B/s took {paced:?}, \
         under the {floor:?} their bytes need"
    );
    assert!(
        fast < floor,
        "at the default rate the same burst took {fast:?}, so the run does not isolate pacing"
    );
}
