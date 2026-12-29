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
    type Bytes: AsRef<[u8]>;    // what Send carries; may hide its content in Debug
    fn on_data(&mut self, data: &[u8], now: Instant);
    fn on_closed(&mut self, now: Instant);
    fn on_deadline(&mut self, now: Instant);
    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>>;   // until None
    fn next_event(&mut self) -> Option<Self::Event>;                   // until None
    fn next_deadline(&self) -> Option<Instant>;
    fn queued(&self) -> usize;  // bytes of the Sends the host has not taken yet
}
```

`Connection` is one connection that carries a stream of bytes: RTSP 1.0 and 2.0, RTMP, client and server. Commands
(`play`, `publish`) are the engine's own methods and keep their `Result`. The way a connection begins
(`on_connected`) is also the engine's own method and **not** part of the trait: no generic code calls it, and each
engine begins differently (a `Security` for RTSP 2.0, nothing for `v2::Router` and `v2::Probe`); the host calls it by
name before it hands the engine to a driver. An engine with many connections (`v2::Server`) has the same methods with
a connection id first, and polls `(ConnectionId, Action)`; it does not implement the trait. Datagram engines (SRT,
WebRTC) and fetching ones (HLS, DASH, Smooth) follow the names and rules, not the trait.

There is no half-close input: a peer that stops sending while it still reads is told as `on_closed` today, and no host
keeps writing after the peer's FIN. A provided method `fn on_eof(&mut self, now: Instant) { self.on_closed(now) }`
can be added when one does, without breaking any implementation.

## Rules

1. **An input returns no output.** Bytes to send are an `Action`, never a return value.
2. **A fact cannot be refused.** `on_data`, `on_closed` and `on_deadline` return nothing: what the peer, the network or
   the time does is never an error, it is an `Event`, told once in one place. Bytes given to an engine that is not
   connected, or that has ended, are ignored. A mistake of the caller is an `Err` of a command only (no connection,
   unknown session, not allowed in this state).
3. **The end of a connection is one event**, `Disconnected(reason)`, whoever ended it, and the last of that connection.
   The reasons are the protocol's own.
4. **`poll` takes the clock**, because the time a request leaves starts its answer timer. `next_deadline` is
   asked again after `poll`, for a send may have started a timer or ended the connection.
5. After `Close` nothing more is sent; the driver writes what came before it, then shuts the stream down.
6. Limits and times come from the caller; an engine reads no clock and opens nothing.
7. **`queued` is what the host has not taken yet**: the bytes of the `Send`s `poll` gave and the host has not written,
   plus those the engine holds for a later `poll`. It goes to zero after a `poll` that returns `None`, and on `Close`.
   A host reads it for backpressure; an engine bounds its commands by it.

`on_closed` after the engine has given the connection up (it has already told `Disconnected` and has a `Close`
still to be polled) only cancels that `Close`: no second `Disconnected`, and nothing else.

## The driver

`broadcast_net::driver::Driver<S, C>` (feature `driver`, pulls `tokio`) drives any `Connection` over any
`AsyncRead + AsyncWrite` stream; it knows no protocol, owns the stream and the engine (`into_parts` gives them back)
and is the one place sockets, the clock and TLS meet the contract. `Driver::step` is one turn of the host's loop: it
writes what the engine queued, reads while a write is pending, and waits for input, a writable stream or
`next_deadline`. Reading, writing and timers take turns: a source that never pauses starves neither a write nor a
timer, and neither reads nor writes starve each other. **What has arrived is heard before the clock**: a deadline
that has passed is served only after what is ready on the stream was read and fed (a poll, no wait), and before a
write that made no progress for `DriverConfig::write` is failed the peer is given the chance to take what is ready
now; every chunk the stream takes starts the bound again. A read of zero bytes, a read error or a write error calls
`on_closed` and the step returns the error; after a write error what the peer sent is still read until its end, bounded by the engine's deadline and the write bound.
Engines arm their timers in `on_connected`, `on_data` and `poll`, never by the driver. After `Close` what came before
it is written, then the stream is ended gracefully (`close_gracefully`: the write side is shut and what the peer
sends is read and thrown away until it closes), within the bound. A dropped `step` loses no byte: the write resumes at
the offset the stream took. `Step` is `Progress` or `Over`. A host awaits a request by looping `step()` and
`next_event()` until its id comes; "read what is ready" is `step()` polled once; a paced sender is a `select!` over
`step()` and the pacer's own time. `Driver::poll_now` polls the engine once at the driver's clock without reading or
writing; `Driver::flush` is a write step with reading switched off.

## The queue every connection engine needs

`broadcast_net::connection::Outbox<E, B>` holds what an engine has to send (`B`, the `Connection::Bytes`) and to tell
(`E`, its event) and the `Phase` of its connection (`Idle`, `Open`, `Ended { close }`, `Closed`). It carries rules 3,
5 and 7 and the `on_closed` rule above: `end` is the engine ending the connection (its last event, then `Close`),
`end_by_host` is `on_closed` (the end told once, the queue dropped, a pending `Close` cancelled), `poll` gives the
sends and then the `Close` once the events are read, and `queued` is what `Connection::queued` answers. An engine that
needs one writes its protocol around it and does not keep a phase or a close flag of its own. `rtmp-runtime`'s
`engine`, `rtsp-runtime`'s `v1` and `v2::Probe` use it. `v2::Client` and `v2::Router` do not: the client outlives its
connections and keeps the order of answers among its writes, and the router puts `Close` in its one action queue.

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
