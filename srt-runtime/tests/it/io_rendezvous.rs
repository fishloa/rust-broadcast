//! Self-vs-self test of the tokio adapter's Rendezvous mode
//! ([`SrtSocket::rendezvous`]): two sockets, each bound to a known loopback
//! port and targeting the other, complete the handshake and exchange data in
//! both directions. Runs everywhere (no external tool); the independent
//! oracle for the same flow is `libsrt_rendezvous.rs`.
#![cfg(feature = "tokio")]

use std::time::Duration;

use srt_runtime::Error;
use srt_runtime::io::SrtSocket;
use tokio::net::UdpSocket;

#[tokio::test]
async fn two_rendezvous_sockets_connect_and_exchange_data() {
    for _ in 0..4 {
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let a_addr = sock_a.local_addr().unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b_addr = sock_b.local_addr().unwrap();
        let a = SrtSocket::rendezvous_from_socket(
            sock_a,
            b_addr,
            srt_runtime::io::SrtSocketConfig::new(
                crate::without_tlpktdrop(),
                crate::io_support::io_config(),
                broadcast_net::net::UdpOptions::new(),
            )
            .with_io(crate::io_support::io_config()),
        );
        let b = SrtSocket::rendezvous_from_socket(
            sock_b,
            a_addr,
            srt_runtime::io::SrtSocketConfig::new(
                crate::without_tlpktdrop(),
                crate::io_support::io_config(),
                broadcast_net::net::UdpOptions::new(),
            )
            .with_io(crate::io_support::io_config()),
        );
        let (a, b) = tokio::time::timeout(Duration::from_secs(120), async { tokio::join!(a, b) })
            .await
            .expect("rendezvous never completed");
        let (mut a, mut b) = (a.expect("a"), b.expect("b"));

        a.send(b"from a").await.unwrap();
        b.send(b"from b").await.unwrap();
        let got_b = tokio::time::timeout(Duration::from_secs(120), b.recv())
            .await
            .expect("b recv timed out")
            .unwrap()
            .expect("b got data");
        let got_a = tokio::time::timeout(Duration::from_secs(120), a.recv())
            .await
            .expect("a recv timed out")
            .unwrap()
            .expect("a got data");
        assert_eq!(&got_b[..], b"from a");
        assert_eq!(&got_a[..], b"from b");
    }
}

/// A rendezvous whose peer never shows up fails with the typed timeout, not a
/// hang.
#[tokio::test]
async fn rendezvous_without_a_peer_times_out() {
    let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // The peer address is a port we release on purpose: nothing answers there.
    let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_addr = sock_b.local_addr().unwrap();
    drop(sock_b);
    let err = SrtSocket::rendezvous_from_socket(
        sock_a,
        b_addr,
        srt_runtime::io::SrtSocketConfig::new(
            crate::handshake_config(),
            crate::io_support::io_config(),
            broadcast_net::net::UdpOptions::new(),
        )
        .with_io(crate::io_support::io_config().with_timeouts(
            crate::io_support::SRT_TIMEOUTS.with_handshake(Duration::from_millis(600)),
        )),
    )
    .await
    .map(|_| ())
    .expect_err("no peer must fail");
    assert!(
        matches!(err, Error::HandshakeTimedOut { .. } | Error::Io { .. }),
        "{err:?}"
    );
}

/// The next datagram `from` sent to `peer`. Ports are the system's to give, so
/// a datagram another test's socket aims at a port it used before (a different
/// initial sequence number and cookie in a retransmission that should be
/// byte-identical) can reach this socket, and is not this rendezvous's.
async fn from_the_rendezvous(
    peer: &UdpSocket,
    from: std::net::SocketAddr,
    buf: &mut [u8],
) -> usize {
    loop {
        let (n, src) = peer.recv_from(buf).await.expect("recv_from");
        if src == from {
            return n;
        }
    }
}

/// A silent rendezvous peer gets the WAVEAHAND again only after the
/// retransmit period (the ticker's first tick is in the future, not now). The
/// clock starts before the rendezvous does, so the first WAVEAHAND cannot have
/// left earlier and a late read by the test cannot shorten the gap it measures.
#[tokio::test]
async fn rendezvous_retransmits_the_wavehand_after_the_retransmit_period() {
    use srt_runtime::SrtPacket;
    use srt_runtime::packet::ControlPacket;
    use std::time::Instant;

    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = peer.local_addr().unwrap();
    let local = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local.local_addr().unwrap();
    let started_at = Instant::now();
    let task = tokio::spawn(SrtSocket::rendezvous_from_socket(
        local,
        peer_addr,
        srt_runtime::io::SrtSocketConfig::new(
            crate::handshake_config(),
            crate::io_support::io_config(),
            broadcast_net::net::UdpOptions::new(),
        )
        .with_io(crate::io_support::io_config()),
    ));

    let mut buf = [0u8; 2048];
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        from_the_rendezvous(&peer, local_addr, &mut buf),
    )
    .await
    .expect("no WAVEAHAND");
    assert!(matches!(
        SrtPacket::parse(&buf[..n]),
        Ok(SrtPacket::Control(ControlPacket::Handshake(_)))
    ));
    let first = buf[..n].to_vec();
    let n2 = tokio::time::timeout(
        Duration::from_secs(5),
        from_the_rendezvous(&peer, local_addr, &mut buf),
    )
    .await
    .expect("no WAVEAHAND retransmit");
    let gap = started_at.elapsed();
    assert_eq!(
        &buf[..n2],
        first.as_slice(),
        "the retransmission is the same WAVEAHAND"
    );
    assert!(
        gap >= Duration::from_millis(200),
        "the WAVEAHAND was retransmitted {gap:?} after the rendezvous began"
    );
    task.abort();
}
