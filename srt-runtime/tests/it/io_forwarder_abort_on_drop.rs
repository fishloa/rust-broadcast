//! Item 3 — dropping a [`SrtSocket::connect_from`]ed caller must abort its
//! dedicated-socket forwarder task, not merely drop the [`Driver`]'s own
//! `Arc<UdpSocket>` reference.
//!
//! Pre-fix, `spawn_dedicated_socket_forwarder`'s task held its own clone of
//! that `Arc` and looped on `recv_from` forever; dropping `SrtSocket` only
//! dropped the `Driver`'s reference, so the forwarder — with no datagram ever
//! arriving to make its next `tx.send` fail — stayed parked on the socket
//! indefinitely, keeping the local port bound. A later attempt to bind that
//! same local address then failed with `AddrInUse`.

#![cfg(feature = "tokio")]

use srt_runtime::io::{SrtListener, SrtSocket, SrtSocketConfig};

#[tokio::test]
async fn caller_drop_releases_its_local_port_for_reuse() {
    let mut listener = SrtListener::bind(
        "127.0.0.1:0",
        SrtSocketConfig::new(
            crate::handshake_config(),
            crate::io_support::io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("bind listener");
    let listener_addr = listener.local_addr().expect("listener local addr");
    let accept_jh = tokio::spawn(async move {
        let s = listener.accept().await.expect("accept");
        (listener, s)
    });

    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind free port");
    let local = sock.local_addr().expect("local addr");

    let caller = SrtSocket::connect_from_socket(
        sock,
        listener_addr,
        srt_runtime::io::SrtSocketConfig::new(
            crate::handshake_config(),
            crate::io_support::io_config(),
            broadcast_net::net::UdpOptions::new(),
        )
        .with_io(crate::io_support::io_config()),
    )
    .await
    .expect("connect_from");
    let (_listener, accepted) = accept_jh.await.expect("join accept");

    drop(caller);
    drop(accepted);

    // Task abort is scheduled, not synchronous with `drop`: yield to the
    // (current-thread) runtime until the aborted forwarder has been dropped
    // and the port is free — no wall-clock sleep, bounded by an iteration
    // count.
    let mut freed = false;
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if tokio::net::UdpSocket::bind(local).await.is_ok() {
            freed = true;
            break;
        }
    }
    assert!(
        freed,
        "local port {local} still held after the caller `SrtSocket` was dropped \
         — the dedicated-socket forwarder task leaked (pre-fix: it holds its own \
         `Arc<UdpSocket>` clone and is never explicitly aborted)"
    );
}
