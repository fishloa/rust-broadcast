//! Applies one [`UdpOptions`] to a real UDP socket with `socket2`
//! (`SO_REUSEADDR`/`SO_REUSEPORT`, `SO_RCVBUF`, the multicast join).
//!
//! This is the workspace's one UDP bind: `dvb-stream`, `multimux` and
//! `srt-runtime` all pass their [`UdpOptions`] to [`bind_udp`] instead of
//! repeating the per-OS option list. [`recv_buffer_size`] reads back what the
//! kernel granted, which can differ from what was asked.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::net::{JoinMismatch, MulticastJoin, UdpOptions};

#[cfg(unix)]
use std::os::fd::AsFd as RawSocket;
#[cfg(windows)]
use std::os::windows::io::AsSocket as RawSocket;

/// Creates, configures, joins and binds one UDP socket for `addr`, returning
/// it non-blocking and ready to hand to a runtime.
///
/// This is the workspace's single datagram bind: every consumer that needs
/// `SO_REUSEADDR` / `SO_REUSEPORT`, a socket receive buffer and a multicast
/// join passes its [`UdpOptions`] here rather than repeating the per-OS option
/// list. `SO_REUSEPORT` is applied only where `socket2` provides it (a Unix
/// that is not solaris, illumos, cygwin, nuttx or wasi); elsewhere the request
/// is ignored rather than mis-set.
///
/// A bind requests the receive buffer but does not fail over it when only that
/// request fails (the kernel at most clamps the size); a multicast join failure
/// is returned.
///
/// # Errors
///
/// [`check_udp`]'s refusals (the bind address is not a multicast address, the
/// group is of the other family than the bind address, the interface is of the
/// other family than the group, or the source is not a usable source); any
/// socket option or bind failure; any multicast-join failure. A source-specific
/// IPv6 join is [`io::ErrorKind::Unsupported`].
pub fn bind_udp(addr: SocketAddr, options: &UdpOptions) -> io::Result<std::net::UdpSocket> {
    bind_udp_with(addr, options, open).map(std::net::UdpSocket::from)
}

/// The kernel's receive-buffer size for `socket` (`SO_RCVBUF`): what a bind's
/// requested [`UdpOptions::recv_buffer_bytes`] became after the OS clamped it.
///
/// # Errors
///
/// The socket option read failed.
pub fn recv_buffer_size<S: RawSocket>(socket: &S) -> io::Result<usize> {
    socket2::SockRef::from(socket).recv_buffer_size()
}

/// [`bind_udp`]'s body with the socket factory as a parameter, so the
/// receive-buffer fallback is exercised without needing a real kernel to
/// refuse `SO_RCVBUF`.
fn bind_udp_with(
    addr: SocketAddr,
    options: &UdpOptions,
    open: impl Fn(SocketAddr, &UdpOptions, Option<NonZeroU32>) -> io::Result<Socket>,
) -> io::Result<Socket> {
    check_udp(addr, options)?;
    match open(addr, options, options.recv_buffer_bytes) {
        Err(error) if options.recv_buffer_bytes.is_some() => {
            tracing::warn!(
                error = %error,
                requested = options.recv_buffer_bytes,
                "SO_RCVBUF not applied; the socket keeps the OS default"
            );
            open(addr, options, None)
        }
        other => other,
    }
}

/// Rejects options that cannot apply to `addr` before any socket is made:
/// [`io::ErrorKind::InvalidInput`] when the join's group or the bind address is
/// not a multicast address, when the group and the bind address are of
/// different families, or when [`UdpOptions::validate`] refuses the join.
///
/// # Errors
///
/// The two refusals above.
pub fn check_udp(addr: SocketAddr, options: &UdpOptions) -> io::Result<()> {
    if let Some(join) = &options.join
        && join.group.is_ipv4() != addr.is_ipv4()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "multicast group is of the other address family than the bind address",
        ));
    }
    options
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.reason()))
}

fn open(
    addr: SocketAddr,
    options: &UdpOptions,
    recv_buffer: Option<NonZeroU32>,
) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if options.reuse_address {
        socket.set_reuse_address(true)?;
    }
    #[cfg(all(
        unix,
        not(any(
            target_os = "solaris",
            target_os = "illumos",
            target_os = "cygwin",
            target_os = "nuttx",
            target_os = "wasi"
        ))
    ))]
    if options.reuse_port {
        socket.set_reuse_port(true)?;
    }
    if let Some(n) = recv_buffer {
        socket.set_recv_buffer_size(usize::try_from(n.get()).unwrap_or(usize::MAX))?;
    }
    if let Some(ttl) = options.send_ttl {
        match addr.ip() {
            IpAddr::V4(_) => {
                let ttl = u8::try_from(ttl.get()).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "IPv4 multicast TTL is above 255",
                    )
                })?;
                socket.set_multicast_ttl_v4(u32::from(ttl))?;
            }
            IpAddr::V6(_) => {
                let hops = i32::try_from(ttl.get()).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "IPv6 hop limit is above i32::MAX",
                    )
                })?;
                let hops = u32::try_from(hops).unwrap_or(0);
                socket.set_unicast_hops_v6(hops)?;
                socket.set_multicast_hops_v6(hops)?;
            }
        }
    }
    if let Some(interface) = &options.send_interface {
        match addr.ip() {
            IpAddr::V4(_) => {
                socket.set_multicast_if_v4(&interface.ipv4())?;
            }
            IpAddr::V6(_) => {
                socket.set_multicast_if_v6(interface.ipv6_index())?;
            }
        }
    }
    socket.bind(&SockAddr::from(addr))?;
    if let Some(join) = &options.join {
        join_group(&socket, join)?;
    }
    socket.set_nonblocking(true)?;
    Ok(socket)
}

/// Joins `join`'s group, any-source or source-specific. A name or index that
/// does not name an IPv4 interface joins on the OS-chosen one (the previous
/// behaviour for an unspecified interface); [`UdpOptions::validate`] has
/// already refused a source of the other family or a source that is itself a
/// group.
fn join_group(socket: &Socket, join: &MulticastJoin) -> io::Result<()> {
    let interface = &join.interface;
    match (join.group, join.source) {
        (IpAddr::V4(group), None) => socket.join_multicast_v4(&group, &interface.ipv4()),
        (IpAddr::V4(group), Some(IpAddr::V4(source))) => {
            socket.join_ssm_v4(&source, &group, &interface.ipv4())
        }
        (IpAddr::V6(_), Some(_)) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "source-specific IPv6 multicast joins are not supported; set the join's source to none",
        )),
        (IpAddr::V6(group), None) => socket.join_multicast_v6(&group, interface.ipv6_index()),
        (IpAddr::V4(_), Some(IpAddr::V6(_))) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            JoinMismatch::SourceFamily.reason(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::net::Ipv4Addr;

    /// A refused `SO_RCVBUF` request must be retried without it: the socket is
    /// still returned, and the first failure is not propagated (audit a23cp
    /// #3436).
    #[test]
    fn a_refused_recv_buffer_request_is_retried_without_it() {
        let calls = Cell::new(0u32);
        let recv_buffer = NonZeroU32::new(64 * 1024).expect("non-zero");
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let options = UdpOptions::new().with_recv_buffer_bytes(recv_buffer);

        let result = bind_udp_with(addr, &options, |addr, _options, recv_buffer| {
            calls.set(calls.get() + 1);
            if recv_buffer.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SO_RCVBUF refused by the injected factory",
                ));
            }
            std::net::UdpSocket::bind(addr).map(Socket::from)
        });

        assert!(
            result.is_ok(),
            "the bind must be retried without the receive buffer"
        );
        assert_eq!(
            calls.get(),
            2,
            "one attempt with the buffer, one without it"
        );
    }

    /// Without a receive-buffer request there is nothing to fall back from, so
    /// a failed bind is reported as-is instead of retried (audit a23cp #3436).
    #[test]
    fn a_send_ttl_above_255_is_refused_for_an_ipv4_socket() {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let options = UdpOptions::new().with_send_ttl(NonZeroU32::new(256).expect("non-zero"));
        let error = bind_udp(addr, &options).expect_err("TTL above 255 is refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    }

    #[test]
    fn a_send_ttl_and_interface_are_applied_to_a_real_socket() {
        let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
        let options = UdpOptions::new()
            .with_send_ttl(NonZeroU32::new(4).expect("non-zero"))
            .with_send_interface(crate::net::MulticastInterface::V4(Ipv4Addr::LOCALHOST));
        let socket = bind_udp(addr, &options).expect("bind");
        let sock = socket2::SockRef::from(&socket);
        assert_eq!(sock.multicast_ttl_v4().expect("TTL"), 4);
        assert_eq!(
            sock.multicast_if_v4().expect("interface"),
            Ipv4Addr::LOCALHOST
        );
    }

    #[test]
    fn a_failed_bind_without_a_recv_buffer_request_is_not_retried() {
        let calls = Cell::new(0u32);
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));

        let result = bind_udp_with(addr, &UdpOptions::new(), |_addr, _options, _recv_buffer| {
            calls.set(calls.get() + 1);
            Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "injected bind failure",
            ))
        });

        assert!(result.is_err(), "the bind failure is reported");
        assert_eq!(calls.get(), 1, "no retry without an option to drop");
    }
}
