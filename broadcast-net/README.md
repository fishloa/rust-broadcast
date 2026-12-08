# broadcast-net

[![crates.io](https://img.shields.io/crates/v/broadcast-net.svg)](https://crates.io/crates/broadcast-net)
[![docs.rs](https://img.shields.io/docsrs/broadcast-net)](https://docs.rs/broadcast-net)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)

**The runtime foundation of the rust-broadcast workspace: the retry and reconnect schedules, connection timeouts, ABR variant choice, UDP socket options, byte spans and the HTTP range, `Date` and URL helpers that the sans-IO runtimes, clients and origin share.**

## What it does / what it does not

`broadcast-net` holds the policy and the network vocabulary that more than one
runtime needs and that no wire format needs. It used to live in
`broadcast-common`; it moved out so that a change to a retry schedule or an
HTTP helper no longer forces a major release on every parser crate.

A wire or syntax crate (`dvb-si`, `mpeg-ts`, `isobmff`, `transmux`, the manifest
crates, ...) never depends on it, and a workspace guard (`dep_policy`) fails CI
if one does. The core reads no clock and performs no I/O: every
number (a retry step, a timeout, a bound) is supplied by the caller, and the
crate carries no `Default` that would choose one. The opt-in `socket2` feature
adds `udp_bind`, the one host-side applier of `UdpOptions` to a real socket.

## Modules

| Module | What it is |
|---|---|
| `backoff` | `RetrySchedule`, `BackoffSteps`, `RetryLimit`, `ReconnectPolicy`: bounded, jittered reconnect delays; the one retry/give-up owner |
| `canonical` | `decimal`: a number from a resource name only in its one canonical spelling (no sign, no leading zero) |
| `timeouts` | `Timeouts`: connect, handshake, read-idle and write bounds |
| `abr` | `Variant`, `Policy`, `choose_variant`: highest-bandwidth variant under the caller's limits |
| `net` | `UdpOptions`, `MulticastJoin`, `MulticastInterface`: socket options as data, applied by the host |
| `udp_bind` (feature `socket2`) | `bind_udp`: applies `UdpOptions` to a real UDP socket |
| `range` | `range_header`: the `Range: bytes=` value for a `broadcast_core::range::ByteRange`, an empty range a typed `InclusiveRangeError` |
| `failures` | `FailureCounter`, `Attempts`, `Verdict`, `verdict`: the one consecutive-failure counter and give-up verdict |
| `range_request` | `select`: HTTP `Range` request policy for an origin |
| `content_range` | RFC 9110 `Content-Range` |
| `weighted_queue` | A byte-weighted FIFO |
| `http_date` (feature `http-date`) | RFC 9110 §5.6.7 `Date` and `Retry-After` dates |
| `url_ref` (feature `url`) | Guarded RFC 3986 reference resolution |
| `mono_utc` (feature `jiff`) | `MonoUtc`: a monotonic-to-UTC anchor, mapped both ways |
| `range_conv` (feature `dash`) | `byte_range_from_spec`: the DASH `ByteRangeSpec` resolved to a `ByteRange` |

## Standards supported

This crate implements policy and vocabulary rather than a wire format, so the
workspace round-trip gate does not apply; each helper's behaviour is pinned by
its own tests.

| Standard | Scope | Status |
|---|---|---|
| RFC 9110 §5.6.7, §14.2, §14.4 | `http_date`, `range`/`range_request`, `content_range` | The forms the runtimes read and write |
| RFC 3986 §5 | `url_ref` | Reference resolution through the `url` crate, ASCII controls refused |

## Feature flags

| Feature | Default | What it enables |
|---|---|---|
| `std` | yes | Links `std`; off gives `#![no_std]` + `alloc` |
| `jiff` | no | `mono_utc` |
| `http-date` | no | `http_date` (implies `std`) |
| `url` | no | `url_ref` |
| `socket2` | no | `udp_bind`, which applies `UdpOptions` to a real socket (implies `std`) |
| `serde` | no | `Serialize`/`Deserialize` on `ReconnectPolicy`'s parts, forwarded to `broadcast-core/serde` |
| `dash` | no | `range_conv` over `broadcast_dash::ByteRangeSpec` (implies `std`) |

```toml
[dependencies]
broadcast-net = "0.2"
```

## Licence

MIT OR Apache-2.0.
