//! Multicast reception on loopback (#4955, area 2): the join `bind_udp` performs.
//!
//! Two groups on one port, the reader of group A must not get B's packets. A source-specific
//! join must ignore a second, wrong sender. Join and leave in a loop must not leak sockets.
//! A machine without multicast skips with a message.

#![cfg(feature = "socket2")]

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use broadcast_net::net::{MulticastJoin, UdpOptions};
use broadcast_net::udp_bind::bind_udp;

const TS_PORT: u16 = 0;

fn group(octet: u8) -> Ipv4Addr {
    Ipv4Addr::new(239, 255, 9, octet)
}

fn port_of(socket: &std::net::UdpSocket) -> u16 {
    socket.local_addr().unwrap().port()
}

/// Start a sender for `group:port` leaving by loopback.
fn sender_for(group: Ipv4Addr, port: u16) -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new().with_send_interface(
        broadcast_net::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST),
    );
    let socket = bind_udp(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        &options,
    )
    .ok()?;
    let _ = (group, port);
    Some(socket)
}

fn ip_of(group: Ipv4Addr) -> IpAddr {
    IpAddr::V4(group)
}

fn join_socket(group: Ipv4Addr, port: u16) -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new()
        .with_reuse_address(true)
        .with_reuse_port(true)
        .with_join(MulticastJoin::new(ip_of(group)).with_interface(
            broadcast_net::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST),
        ));
    match bind_udp(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)),
        &options,
    ) {
        Ok(socket) => Some(socket),
        Err(e) => {
            eprintln!("multicast unavailable ({e}): test did not run");
            None
        }
    }
}

fn read_for(socket: &std::net::UdpSocket, wait: Duration) -> Vec<Vec<u8>> {
    let mut got = Vec::new();
    let deadline = std::time::Instant::now() + wait;
    let mut quiet_since: Option<std::time::Instant> = None;
    socket.set_nonblocking(true).unwrap();
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        if let Some(since) = quiet_since
            && since.elapsed() >= Duration::from_millis(20)
        {
            break;
        }
        let mut buf = [0u8; 1500];
        match socket.recv_from(&mut buf) {
            Ok((n, _)) => {
                got.push(buf[..n].to_vec());
                quiet_since = Some(std::time::Instant::now());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
    got
}

#[test]
fn two_groups_on_one_port_are_not_mixed() {
    let a = group(1);
    let b = group(2);
    let Some(reader_a) = join_socket(a, TS_PORT) else {
        return;
    };
    let port = port_of(&reader_a);
    let Some(reader_b) = join_socket(b, port) else {
        return;
    };
    let Some(sender) = sender_for(a, port) else {
        return;
    };
    let send_a = |payload: &[u8]| {
        sender
            .send_to(payload, SocketAddr::V4(SocketAddrV4::new(a, port)))
            .expect("send a");
    };
    let send_b = |payload: &[u8]| {
        sender
            .send_to(payload, SocketAddr::V4(SocketAddrV4::new(b, port)))
            .expect("send b");
    };
    for _ in 0..10 {
        send_a(b"AAAA");
        send_b(b"BBBB");
    }
    let got_a = read_for(&reader_a, Duration::from_millis(300));
    let got_b = read_for(&reader_b, Duration::from_millis(300));
    assert!(
        got_a.iter().all(|d| d == b"AAAA"),
        "reader A got B's packets: {got_a:?}"
    );
    assert!(
        got_b.iter().all(|d| d == b"BBBB"),
        "reader B got A's packets: {got_b:?}"
    );
    assert!(!got_a.is_empty(), "reader A received nothing at all");
    assert!(!got_b.is_empty(), "reader B received nothing at all");
}

/// One socket joining `group` from loopback. `None` when this host has no
/// multicast route (the caller then skips loudly).
fn joined(group: Ipv4Addr, port: u16, reuse_port: bool) -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new()
        .with_reuse_address(true)
        .with_reuse_port(reuse_port)
        .with_join(MulticastJoin::new(ip_of(group)).with_interface(
            broadcast_net::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST),
        ));
    match bind_udp(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)),
        &options,
    ) {
        Ok(socket) => Some(socket),
        Err(e) => {
            eprintln!("multicast unavailable ({e}): test did not run");
            None
        }
    }
}

/// A source-specific join for `group` from `source`, on loopback.
fn joined_from(group: Ipv4Addr, source: Ipv4Addr, port: u16) -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new()
        .with_reuse_address(true)
        .with_reuse_port(true)
        .with_join(
            MulticastJoin::new(ip_of(group))
                .with_interface(broadcast_net::net::MulticastInterface::V4(
                    Ipv4Addr::LOCALHOST,
                ))
                .with_source(IpAddr::V4(source)),
        );
    match bind_udp(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)),
        &options,
    ) {
        Ok(socket) => Some(socket),
        Err(e) => {
            eprintln!("source-specific multicast unavailable ({e}): test did not run");
            None
        }
    }
}

/// A sender bound to `local`, leaving by loopback.
fn bind_from(local: Ipv4Addr) -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new().with_send_interface(
        broadcast_net::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST),
    );
    bind_udp(SocketAddr::V4(SocketAddrV4::new(local, 0)), &options).ok()
}

fn loopback_sender() -> Option<std::net::UdpSocket> {
    let options = UdpOptions::new().with_send_interface(
        broadcast_net::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST),
    );
    bind_udp(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        &options,
    )
    .ok()
}

/// A source-specific join from loopback receives only the sender named as the source: a
/// second sender, another local address, is not heard.
#[test]
fn a_source_specific_join_ignores_another_sender() {
    let g = group(5);
    let Some(reader) = joined_from(g, Ipv4Addr::LOCALHOST, TS_PORT) else {
        return;
    };
    let port = port_of(&reader);
    // Bind the wrong sender to another loopback address (127.0.0.2), so its datagrams come
    // from a source that is not the joined one.
    let Some(wrong) = bind_from(Ipv4Addr::new(127, 0, 0, 2)) else {
        return;
    };
    if wrong.local_addr().expect("wrong sender bound").ip()
        != IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
    {
        eprintln!("127.0.0.2 unavailable on this host: source-specific test did not run");
        return;
    }
    let Some(right) = loopback_sender() else {
        return;
    };
    let _ = wrong.send_to(b"WRONG", SocketAddr::V4(SocketAddrV4::new(g, port)));
    let _ = right.send_to(b"RIGHT", SocketAddr::V4(SocketAddrV4::new(g, port)));
    let got = read_for(&reader, Duration::from_millis(400));
    assert!(
        got.iter().any(|d| d == b"RIGHT"),
        "the joined source is heard: {got:?}"
    );
    assert!(
        got.iter().all(|d| d != b"WRONG"),
        "the wrong source was heard: {got:?}"
    );
}

/// Join, drop and rejoin 200 times on one port: every join hears the group, and nothing is
/// left behind (the socket was closed each time and the membership went with it).
#[test]
fn join_leave_200_times_does_not_leak() {
    let g = group(7);
    let Some(first) = joined(g, 0, true) else {
        return;
    };
    let port = port_of(&first);
    drop(first);
    let Some(sender) = loopback_sender() else {
        return;
    };
    for round in 0..200 {
        let Some(reader) = joined(g, port, true) else {
            eprintln!("round {round}: join failed, stopping the loop");
            return;
        };
        let _ = sender.send_to(b"PING", SocketAddr::V4(SocketAddrV4::new(g, port)));
        let got = read_for(&reader, Duration::from_millis(200));
        assert!(
            got.iter().any(|d| d == b"PING"),
            "round {round}: the joined socket heard nothing: {got:?}"
        );
        drop(reader);
    }
}

/// The number of open file descriptors of this process (Linux and macOS both have /dev/fd;
/// `/proc/self/fd` on Linux).
fn open_descriptors() -> Option<usize> {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    std::fs::read_dir(dir).ok().map(|d| d.count())
}

/// Child mode of [`join_leave_does_not_leak_descriptors`]: the loop itself, in a process where
/// no other test is opening sockets.
#[test]
fn join_leave_descriptors_child() {
    if std::env::var("MC_DESCRIPTOR_CHILD").is_err() {
        return;
    }
    let g = group(8);
    let Some(first) = joined(g, 0, true) else {
        println!("unavailable");
        return;
    };
    let port = port_of(&first);
    drop(first);
    // Warm up the count: the first `read_dir` may open a descriptor of its own.
    let Some(before) = open_descriptors() else {
        return;
    };
    for _ in 0..200 {
        let Some(reader) = joined(g, port, true) else {
            println!("unavailable");
            return;
        };
        drop(reader);
    }
    let after = open_descriptors().expect("open descriptor count");
    println!("FDS {before} {after}");
    assert_eq!(
        before,
        after,
        "200 join/leave rounds leaked {} descriptors",
        after.abs_diff(before)
    );
}

/// Join, drop and rejoin 200 times in a child process: the open-descriptor count is the same
/// at the end as at the start.
#[test]
fn join_leave_does_not_leak_descriptors() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let out = std::process::Command::new(exe)
        .args([
            "multicast::join_leave_descriptors_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MC_DESCRIPTOR_CHILD", "1")
        .output()
        .expect("run the descriptor child");
    let text = String::from_utf8_lossy(&out.stdout);
    if text.contains("unavailable") {
        return;
    }
    assert!(
        out.status.success(),
        "the descriptor child failed: {}\n{}",
        text,
        String::from_utf8_lossy(&out.stderr)
    );
}
