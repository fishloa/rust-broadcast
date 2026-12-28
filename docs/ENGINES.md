# The engine contract

How every protocol engine of the workspace is driven. It completes "Engine verbs" of
[API-CONVENTIONS.md](API-CONVENTIONS.md). `Stage` (`broadcast_core::stage`) is the contract for data that flows
through (demuxers, muxers); this one is for a conversation with a peer (RTSP, RTMP, SRT, WebRTC, HLS, DASH, Smooth).

## Layers

| Layer | Knows | Does not know |
|---|---|---|
| Engine | the protocol, its state, its timers | sockets, clock, threads, TLS |
| Driver | sockets, clock, TLS | the protocol |
| Host | what is wanted: play this, serve that | either |

## The shape

```rust
// broadcast_net::connection
#[non_exhaustive]
pub enum Action<B = Vec<u8>> { Send(B), PauseRead, ResumeRead, Close }

pub trait Connection {
    type Event;
    type Error;                 // mistakes of the caller only
    type Bytes: AsRef<[u8]>;    // what Send carries; may hide its content in Debug
    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), Self::Error>;
    fn on_closed(&mut self, now: Instant);
    fn on_deadline(&mut self, now: Instant);
    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>>;   // until None
    fn next_event(&mut self) -> Option<Self::Event>;                   // until None
    fn next_deadline(&self) -> Option<Instant>;
}
```

`Connection` is one connection that carries a stream of bytes: RTSP 1.0 and 2.0, RTMP, client and server. Commands
(`play`, `publish`) and the way a connection begins (`on_connected`) are the engine's own methods. An engine with many
connections (`v2::Server`) has the same methods with a connection id first, and polls `(ConnectionId, Action)`; it does
not implement the trait. Datagram engines (SRT, WebRTC) and fetching ones (HLS, DASH, Smooth) follow the names and
rules, not the trait.

## Rules

1. **An input returns no output.** Bytes to send are an `Action`, never a return value.
2. **`Err` means the caller made a mistake** (no connection, unknown session, not allowed in this state). What the peer,
   the network or the time does is never an `Err`: it is an `Event`. So a failure is told once, in one place.
3. **A timer and a closed connection cannot be refused:** `on_deadline` and `on_closed` return nothing.
4. **The end of a connection is one event**, `Disconnected(reason)`, whoever ended it, and the last of that connection.
   The reasons are the protocol's own.
5. **`poll` takes the clock**, because the time a request leaves starts its answer timer. `next_deadline` is
   asked again after `poll`, for a send may have started a timer.
6. After `Close` nothing more is sent; the driver writes what came before it.
7. Limits and times come from the caller; an engine reads no clock and opens nothing.

`on_closed` after the engine has given the connection up (it has already told `Disconnected` and has a `Close`
still to be polled) only cancels that `Close`: no second `Disconnected`, and nothing else.

## Where it lives

In `broadcast-net`, which only the runtimes use: a change of the trait then concerns them and not every parser crate.
`sansio::Protocol` was considered and not taken: it cannot say that reading has to pause, and its major versions would
become ours.

## Which engine is on the contract

A new engine is a new type beside the present one: the present sessions return their bytes and
must not change, so the contract's type owns one and drives it.

| Crate | Engine on the contract | Present, beside it |
|---|---|---|
| `rtmp-runtime` | `engine::Client`, `engine::Server` | `client::ClientSession`, `server::ServerSession` |
| `rtsp-runtime` | `v1::Client`, `v1::Server` (RTSP 1.0, always built) | `ClientSession`, `ServerSession` |
| `rtsp-runtime` (feature `rtsp2`) | `v2::Client`, `v2::Probe`, `v2::Router`; `v2::Server` for many connections | none |
