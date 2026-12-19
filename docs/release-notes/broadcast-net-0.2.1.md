# broadcast-net 0.2.1

_Released 2026-12-19._

### Added

- `net::UdpOptions::send_ttl` (`with_send_ttl`), the multicast TTL (IPv4) or multicast hop limit (IPv6) only, never the IPv6 unicast hop limit, and `UdpOptions::send_interface` (`with_send_interface`), applied by `udp_bind::bind_udp` as the outgoing multicast interface (`IP_MULTICAST_IF` / `IPV6_MULTICAST_IF`). `UdpOptions::validate_send_interface` refuses a system interface name (`SendInterfaceError::Name`) or a kind of the other address family (`SendInterfaceError::Family`) with a typed error; the bind returns it as `InvalidInput` (issue #5018).

---

Published from tag `broadcast-net-v0.2.1`.
