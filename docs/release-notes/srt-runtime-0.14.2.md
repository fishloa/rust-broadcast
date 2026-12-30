# srt-runtime 0.14.2

_Released 2026-12-30._

For SRT senders and listeners. A security fix limits key derivation per peer on a passphrase listener; senders send retransmissions ahead of new data, drop too-late packets and back off less aggressively; a clean close delivers the packets that waited for their play time; and the tokio adapter can refuse cleartext data.

## Security

**Medium: one socket could make a listener with a passphrase spend a core on key derivation.** Every CONCLUSION with wrong Key Material cost a PBKDF2 run, even the same datagram sent again: 5 000 a second from one socket held other handshakes up for about a second (#5187). The listener now shares one KEK cache across its handshakes, and counts failed derivations per peer (an IPv4 address or an IPv6 /64); past `ListenerLimits::key_failures_per_peer` (4, 8, 50 and 100 for Embedded, Device, Server and Headend) in one `ListenerLimits::key_failure_window` (1 s) a request that needs a new key gets no answer until the window ends. One source address and port gets one failure a window. `SrtListener::key_requests_refused` counts them. Connections already made were not affected. Upgrade listeners on the open internet.

## Behaviour changes for senders

- **A retransmission a NAK asks for goes out before queued new data**; a packet older than 1.25 times the latency is sent when nothing else waits. With 20 % spare bandwidth and 10 % loss a receiver got 41 % of packets and now gets 99.9 % (#5286).
- **The retransmission timeout runs from the last progress** of the acknowledged point or the last NAK, and no longer resends packets that were not sent yet. A NAK gets a packet resent once a round trip, not every 20 ms. At 1 to 4 % loss the old blind copies helped slightly and now fewer packets arrive (#5286).
- **With Too-Late Packet Drop negotiated, a sent packet not acknowledged after 1.25 times the latency, at least one second, is dropped** when newer data comes or the send window is full, instead of staying until acknowledged (#5286).
- **A rendezvous sends the configured Stream ID when this side is the initiator** and reports the peer's in `NegotiatedParams::stream_id`; configure it on both sides (#5286).
- **A clean close delivers what the receiver held**: a SHUTDOWN ends sending at once and receiving once every packet that arrived before it has been delivered at its play time (`LinkEnd::PeerShutdown`); a packet not due one latency after the SHUTDOWN is delivered then, and an unfillable gap is reported as damage (#5187).
- `SocketStats::late_dropped` and `too_late_dropped` count again (they had stayed zero since the link engine took over the counting).

## What is new

- `SrtListener::refusals`: the handshakes a listener refused over encryption as a `watch` channel of `ListenerRefusals`, so a host can log them (#5248).
- `IoConfig::refuse_cleartext` and `with_cleartext_refused`: an encrypted tokio connection can refuse a DATA packet sent in the clear and report it as damage (#5248).
- `SrtUrl::pbkeylen` (#5248); `SocketStats::send_dropped` and `LinkCounts::send_dropped` (#5286).
- `ListenerLimits::{key_failures_per_peer, key_failure_window}` with their `with_*` setters, and `SrtListener::key_requests_refused` (#5187).

## Fixed

- `HandshakePacket` refuses extension contents that are not whole 4-byte words with `Error::InvalidField` instead of writing a length one word short (#5286).
- A clean close no longer loses about one latency of the stream without a report (#5187).

## Other changes

- Code tables are declared once, one row per code; `name()` of these enums is now a `const fn`.

## Upgrading

No API break. Raise `key_failures_per_peer` if many callers share one address. Senders benefit automatically; tune `max_bw` as before.

---

Published from tag `srt-runtime-v0.14.2`.
