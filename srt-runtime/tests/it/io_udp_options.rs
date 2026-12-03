//! The tokio adapter binds its sockets with the caller's `UdpOptions` and
//! reports the receive buffer the kernel granted. A kernel may grant more or
//! less than asked (Linux doubles the request and clamps it to `rmem_max`,
//! macOS rounds), so each grant is checked against a lower bound of half the
//! request, and the *effect* of the option is checked by comparing two
//! different requests, which no single system default can satisfy.
#![cfg(feature = "tokio")]

use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::time::Duration;

use broadcast_net::net::UdpOptions;
use broadcast_net::udp_bind;
use srt_runtime::io::{SrtListener, SrtSocket};

const SMALL_REQUEST: u32 = 128 * 1024;
const LARGE_REQUEST: u32 = 512 * 1024;

fn requesting(bytes: u32) -> UdpOptions {
    UdpOptions::new().with_recv_buffer_bytes(NonZeroU32::new(bytes).unwrap())
}

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test]
async fn a_listener_applies_the_requested_receive_buffer() {
    let small = SrtListener::bind(
        loopback(),
        crate::io_support::socket_config().with_udp(requesting(SMALL_REQUEST)),
    )
    .await
    .unwrap();
    let large = SrtListener::bind(
        loopback(),
        crate::io_support::socket_config().with_udp(requesting(LARGE_REQUEST)),
    )
    .await
    .unwrap();
    let (small, large) = (
        small.recv_buffer_size().unwrap(),
        large.recv_buffer_size().unwrap(),
    );
    assert!(
        small >= usize::try_from(SMALL_REQUEST / 2).unwrap(),
        "asked {SMALL_REQUEST}, granted {small}"
    );
    assert!(
        large > small,
        "asked {LARGE_REQUEST} then {SMALL_REQUEST}: granted {large} then {small}"
    );
}

#[tokio::test]
async fn a_caller_applies_the_requested_receive_buffer() {
    let mut listener = SrtListener::bind(loopback(), crate::io_support::socket_config())
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let mut callers = Vec::new();
    for request in [SMALL_REQUEST, LARGE_REQUEST] {
        callers.push(
            SrtSocket::connect_from(
                loopback(),
                addr,
                crate::io_support::socket_config().with_udp(requesting(request)),
            )
            .await
            .unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(120), listener.accept())
            .await
            .unwrap()
            .unwrap();
    }
    let (small, large) = (
        callers[0].recv_buffer_size().unwrap(),
        callers[1].recv_buffer_size().unwrap(),
    );
    assert!(
        small >= usize::try_from(SMALL_REQUEST / 2).unwrap(),
        "asked {SMALL_REQUEST}, granted {small}"
    );
    assert!(
        large > small,
        "asked {SMALL_REQUEST} then {LARGE_REQUEST}: granted {small} then {large}"
    );
}

#[tokio::test]
async fn a_rendezvous_socket_applies_the_requested_receive_buffer() {
    for _ in 0..4 {
        let (port_a, port_b) = (free_port(), free_port());
        let (a_addr, b_addr): (SocketAddr, SocketAddr) = (
            format!("127.0.0.1:{port_a}").parse().unwrap(),
            format!("127.0.0.1:{port_b}").parse().unwrap(),
        );
        let a = SrtSocket::rendezvous(
            a_addr,
            b_addr,
            crate::io_support::socket_config().with_udp(requesting(LARGE_REQUEST)),
        );
        let b = SrtSocket::rendezvous(
            b_addr,
            a_addr,
            crate::io_support::socket_config().with_udp(requesting(SMALL_REQUEST)),
        );
        let Ok((a, b)) =
            tokio::time::timeout(Duration::from_secs(120), async { tokio::join!(a, b) }).await
        else {
            continue;
        };
        let (Ok(a), Ok(b)) = (a, b) else { continue };
        let (large, small) = (a.recv_buffer_size().unwrap(), b.recv_buffer_size().unwrap());
        assert!(
            small >= usize::try_from(SMALL_REQUEST / 2).unwrap(),
            "asked {SMALL_REQUEST}, granted {small}"
        );
        assert!(
            large > small,
            "asked {LARGE_REQUEST} and {SMALL_REQUEST}: granted {large} and {small}"
        );
        return;
    }
    panic!("no rendezvous completed in four attempts");
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind(loopback())
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A socket the caller built is used as given: the connection keeps its
/// receive buffer, and the peer sees the socket's own address.
#[tokio::test]
async fn a_pre_bound_socket_is_used_as_given() {
    let mut listener = SrtListener::bind(loopback(), crate::io_support::socket_config())
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.map(|s| (listener, s)) });

    let socket = udp_bind::bind_udp(loopback(), &requesting(LARGE_REQUEST)).unwrap();
    let own_addr = socket.local_addr().unwrap();
    let own_buffer = udp_bind::recv_buffer_size(&socket).unwrap();
    let socket = tokio::net::UdpSocket::from_std(socket).unwrap();

    let caller = SrtSocket::connect_from_socket(socket, addr, crate::io_support::socket_config())
        .await
        .unwrap();
    let (_listener, accepted) = tokio::time::timeout(Duration::from_secs(120), accept)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(caller.recv_buffer_size().unwrap(), own_buffer);
    assert_eq!(accepted.peer_addr(), own_addr);
}

#[tokio::test]
async fn a_listener_binds_the_first_address_that_can_be_bound() {
    let unbindable: SocketAddr = "192.0.2.1:0".parse().unwrap();
    let candidates = [unbindable, loopback()];
    let listener = SrtListener::bind(
        &candidates[..],
        crate::io_support::socket_config().with_udp(UdpOptions::new()),
    )
    .await
    .unwrap();
    assert!(listener.local_addr().unwrap().ip().is_loopback());
}
