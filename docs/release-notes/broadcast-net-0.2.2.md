# broadcast-net 0.2.2

_Released 2027-01-01._

Two things: the shared engine contract that the RTSP, RTMP and other protocol engines now sit on, with a tokio driver for any of them; and a Linux fix so a socket joining one multicast group no longer receives packets of another group on the same port.

## New

- **`connection`**: the engine contract (#5315). `Connection` (one byte-stream connection: `on_data`, `on_closed`, `on_deadline`, `poll(now)`, `next_event`, `next_deadline`, `queued`) and `Action<B = Vec<u8>>` (`Send`, `PauseRead`, `ResumeRead`, `Close`), no_std + alloc. The module docs hold the rules and a small line-based echo engine with its loop.
- **`driver`** (feature `driver`, pulls `tokio`): `Driver<S, C>`, the one tokio driver of any `Connection` over any `AsyncRead + AsyncWrite` stream: writes with a no-progress bound, reads while it writes, waits for `next_deadline`, honours `PauseRead`/`ResumeRead`, closes in order within the bound, cancels at any await without losing a byte. `DriverConfig` presets and bounds; `Driver::poll_now`; `DriverError` is `UnwindSafe` (#5315).
- **`driver::close_gracefully`**: shuts the write side, then reads and discards what the peer sends until it closes, all within the bound, so a closed socket is not reset with media still in flight (#5315).

- **`connection::Outbox<E, B = Vec<u8>>` and `connection::Phase`** (`Idle`, `Open`, `Ended { close }`, `Closed`): what a byte-stream engine has queued to send (`push_send`, `queued`) and to tell (`push_event`, `next_event`), and the life of its connection (`open`, `end`, `end_by_host`, `poll`). `poll` gives the sends, then `Action::Close` once the events are read. `end_by_host` drops the queue and tells the end once, or only cancels a `Close` the engine had already earned. `rtmp-runtime` and `rtsp-runtime` each kept this queue; it is now written once (#5348).

## Fixed

- `udp_bind::bind_udp`: on Linux a socket that joined an IPv4 or IPv6 multicast group now turns `IP_MULTICAST_ALL` / `IPV6_MULTICAST_ALL` off. Before, two groups on one port were mixed (#4955).

## Upgrading

No API break. `driver` is a new optional feature; it brings `tokio`.

---

Published from tag `broadcast-net-v0.2.2`.
