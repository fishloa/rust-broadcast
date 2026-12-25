//! What one peer can make a listener spend on key derivation (#5187).
//!
//! A Key Material request costs a PBKDF2 run before the listener can tell a
//! wrong passphrase from a right one, and only a wrong one has no use. So the
//! failures are counted, per peer: an IPv4 address, or an IPv6 /64 (RFC 4291
//! §2.5.1, the smallest network one site is given). Past
//! [`ListenerLimits::key_failures_per_peer`] in one
//! [`ListenerLimits::key_failure_window`] nothing more is derived for that
//! peer until the window ends.
//!
//! Callers behind one NAT share an address, so inside a peer each source
//! address and port gets one failure per window: a caller that floods from one
//! socket leaves the others their share.

use super::*;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

const IPV6_INTERFACE_ID_BITS: u32 = 64;

struct PeerFailures {
    since: Instant,
    sources: Vec<SocketAddr>,
}

pub(super) struct KeyFailures {
    per_peer: usize,
    window: Duration,
    max_peers: usize,
    peers: std::collections::HashMap<IpAddr, PeerFailures>,
}

fn peer_of(src: SocketAddr) -> IpAddr {
    match src.ip().to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(
            ip.to_bits() >> IPV6_INTERFACE_ID_BITS << IPV6_INTERFACE_ID_BITS,
        )),
        v4 => v4,
    }
}

impl KeyFailures {
    pub(super) fn new(limits: &ListenerLimits) -> Self {
        KeyFailures {
            per_peer: limits.key_failures_per_peer,
            window: limits.key_failure_window,
            max_peers: limits.max_pending,
            peers: std::collections::HashMap::new(),
        }
    }

    /// Whether a key may be derived for `src` at `now`.
    pub(super) fn admits(&self, src: SocketAddr, now: Instant) -> bool {
        self.peers.get(&peer_of(src)).is_none_or(|peer| {
            now.saturating_duration_since(peer.since) >= self.window
                || (peer.sources.len() < self.per_peer && !peer.sources.contains(&src))
        })
    }

    /// Record that the key derived for `src` did not open its Key Material.
    pub(super) fn note(&mut self, src: SocketAddr, now: Instant) {
        let window = self.window;
        let peer = peer_of(src);
        let expired =
            |failures: &PeerFailures| now.saturating_duration_since(failures.since) >= window;
        if self.peers.len() >= self.max_peers && !self.peers.contains_key(&peer) {
            self.peers.retain(|_, failures| !expired(failures));
            if self.peers.len() >= self.max_peers
                && let Some(oldest) = self
                    .peers
                    .iter()
                    .min_by_key(|(_, failures)| failures.since)
                    .map(|(peer, _)| *peer)
            {
                self.peers.remove(&oldest);
            }
        }
        let failures = self.peers.entry(peer).or_insert_with(|| PeerFailures {
            since: now,
            sources: Vec::new(),
        });
        if expired(failures) {
            failures.since = now;
            failures.sources.clear();
        }
        failures.sources.push(src);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(1);

    fn failures(per_peer: usize, max_pending: usize) -> KeyFailures {
        KeyFailures::new(
            &ListenerLimits::for_profile(broadcast_core::Profile::Server)
                .with_key_failures_per_peer(per_peer)
                .with_key_failure_window(WINDOW)
                .with_max_pending(max_pending),
        )
    }

    fn src(addr: &str) -> SocketAddr {
        addr.parse().expect("address")
    }

    #[test]
    fn one_failure_per_source_and_a_total_per_peer() {
        let now = Instant::now();
        let mut f = failures(2, 16);
        f.note(src("192.0.2.1:1"), now);
        assert!(!f.admits(src("192.0.2.1:1"), now));
        assert!(
            f.admits(src("192.0.2.1:2"), now),
            "another caller of the NAT"
        );
        f.note(src("192.0.2.1:2"), now);
        assert!(!f.admits(src("192.0.2.1:3"), now), "the peer's total");
        assert!(f.admits(src("192.0.2.2:1"), now), "another peer");
        assert!(f.admits(src("192.0.2.1:1"), now + WINDOW));
        f.note(src("192.0.2.1:1"), now + WINDOW);
        assert!(f.admits(src("192.0.2.1:2"), now + WINDOW), "a new window");
    }

    #[test]
    fn an_ipv6_peer_is_its_64_and_a_mapped_address_is_ipv4() {
        let now = Instant::now();
        let mut f = failures(1, 16);
        f.note(src("[2001:db8:1:2:3::4]:9"), now);
        assert!(!f.admits(src("[2001:db8:1:2:ffff::1]:9"), now));
        assert!(f.admits(src("[2001:db8:1:3::1]:9"), now));
        f.note(src("[::ffff:192.0.2.1]:9"), now);
        assert!(!f.admits(src("192.0.2.1:8"), now));
        assert!(f.admits(src("[::ffff:192.0.2.2]:9"), now));
    }

    #[test]
    fn the_table_is_bounded_and_forgets_the_oldest_peer() {
        let now = Instant::now();
        let mut f = failures(1, 2);
        for (i, peer) in ["192.0.2.1:1", "192.0.2.2:1", "192.0.2.3:1"]
            .iter()
            .enumerate()
        {
            f.note(src(peer), now + Duration::from_millis(i as u64));
        }
        let now = now + Duration::from_millis(3);
        assert_eq!(f.peers.len(), 2);
        assert!(f.admits(src("192.0.2.1:1"), now));
        assert!(!f.admits(src("192.0.2.3:1"), now));
    }
}
