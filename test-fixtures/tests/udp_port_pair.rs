//! [`test_fixtures::process::free_udp_port_pair`]: an even loopback port and
//! the next port both bound and held by the guard, so nothing else can take
//! the RTCP port while a test uses the data port.

use std::net::UdpSocket;

#[test]
fn the_pair_holds_an_even_port_and_the_next_one_bound() {
    let mut pair = test_fixtures::process::free_udp_port_pair();
    let port = pair.port();
    assert_eq!(port % 2, 0, "the data port is even");
    assert_eq!(pair.rtcp_port(), port + 1, "the RTCP port is port + 1");
    assert!(
        port >= 20_000,
        "below the OS ephemeral range, {port} is not"
    );
    // Both ports are bound right now: nothing else can bind either.
    assert!(
        UdpSocket::bind(("127.0.0.1", port)).is_err(),
        "the data port is held bound by the pair"
    );
    assert!(
        UdpSocket::bind(("127.0.0.1", pair.rtcp_port())).is_err(),
        "the RTCP port is held bound by the pair"
    );
    // With both sockets taken, the caller owns the bound ports.
    let data = pair.take_data().expect("the bound data socket");
    let rtcp = pair.take_rtcp().expect("the bound RTCP socket");
    assert_eq!(
        data.local_addr().expect("data addr").port(),
        port,
        "the data socket is the pair's data port"
    );
    assert_eq!(
        rtcp.local_addr().expect("rtcp addr").port(),
        pair.rtcp_port(),
        "the RTCP socket is the pair's port + 1"
    );
    assert!(
        UdpSocket::bind(("127.0.0.1", pair.rtcp_port())).is_err(),
        "the handed-over RTCP socket keeps the port reserved"
    );
    drop(data);
    drop(rtcp);
    // Once the guard and its sockets are gone, both ports are free again.
    assert!(UdpSocket::bind(("127.0.0.1", port)).is_ok());
    assert!(UdpSocket::bind(("127.0.0.1", port + 1)).is_ok());
}

#[test]
fn releasing_the_data_socket_keeps_the_rtcp_port_reserved() {
    let pair = test_fixtures::process::free_udp_port_pair();
    let (port, held) = pair.release_data();
    assert_eq!(port % 2, 0);
    assert!(
        UdpSocket::bind(("127.0.0.1", port)).is_ok(),
        "the released data port can be bound"
    );
    assert!(
        UdpSocket::bind(("127.0.0.1", held.rtcp_port())).is_err(),
        "the RTCP port stays held after the data port is released"
    );
    drop(held);
    assert!(UdpSocket::bind(("127.0.0.1", port + 1)).is_ok());
}

#[test]
fn successive_pairs_do_not_repeat_a_port() {
    let first = test_fixtures::process::free_udp_port_pair();
    let second = test_fixtures::process::free_udp_port_pair();
    assert_ne!(
        first.port(),
        second.port(),
        "a pair is never handed out twice"
    );
    assert!(
        first.port() >= 20_000 && first.port() < 32_000,
        "inside the reserved range: {}",
        first.port()
    );
}
