# broadcast-net

[![crates.io](https://img.shields.io/crates/v/broadcast-net.svg)](https://crates.io/crates/broadcast-net)
[![docs.rs](https://img.shields.io/docsrs/broadcast-net)](https://docs.rs/broadcast-net)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

The shared network vocabulary of the rust-broadcast runtimes and clients: retry and reconnect schedules, timeouts, ABR variant choice, UDP socket options as data, and HTTP range, date and URL helpers.

```toml
[dependencies]
broadcast-net = "0.2"
```

## Quick start

Answer an HTTP `Range` request from a representation held in memory, then read the `Content-Range` a server sent back:

```rust
use broadcast_net::content_range::ContentRange;
use broadcast_net::range_request::{RangeStatus, select};

let representation: Vec<u8> = (0..=255u8).collect();
let length = representation.len() as u64;

let selection = select(Some("bytes=-16"), None, length);
assert_eq!(selection.status(), RangeStatus::PartialContent);
assert_eq!(selection.bytes(&representation), Some(&representation[240..]));
assert_eq!(select(Some("bytes=1000-"), None, length).status().code(), 416);

let reply = ContentRange::parse("bytes 240-255/256").expect("a satisfied range");
assert_eq!((reply.first, reply.last, reply.complete_length), (240, 255, Some(256)));
```

## What it does

- Holds the policy and vocabulary that more than one runtime needs and no wire format needs: `backoff` (the one jittered retry and reconnect owner), `failures` (the one consecutive-failure counter), `timeouts`, `abr`, `net` (`UdpOptions`, `MulticastJoin`), `range`, `range_request`, `content_range`, `weighted_queue`.
- `connection`: the engine contract (`docs/ENGINES.md`): `Connection` and `Action` name how a host drives a protocol engine over one byte-stream connection (the shape RTSP 2.0's client and RTMP's sessions implement), and `Outbox` is the queue of sends and events with the life of the connection that those engines share.
- Behind features: `http_date`, `url_ref`, `mono_utc`, `range_conv`, and `udp_bind`, the one applier of `UdpOptions` to a real socket.
- It moved out of `broadcast-common` so a change to a retry schedule or an HTTP helper no longer forces a major release on every parser crate.

Every module: [docs/MODULES.md][modules].

## What it does not do

- It reads no clock and performs no I/O, except `udp_bind` under feature `socket2`.
- It chooses no number. Every timeout, schedule and bound is the caller's; `Timeouts` and `ReconnectPolicy` have no `Default`.
- No wire or syntax crate (`dvb-si`, `mpeg-ts`, `isobmff`, `transmux`, the manifest crates) depends on it; the `dep_policy` workspace guard fails CI if one does.
- It has no wire format of its own, so the workspace round-trip gate does not apply.

## Standards

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF RFC 9110 §5.6.7 | HTTP dates (the IMF-fixdate and the two obsolete forms) in `Date` and `Retry-After`, feature `http-date` | read | Writing a date |
| IETF RFC 9110 §14.1 to §14.4, §15.5.17 | The `Range: bytes=` header value for a byte range (`range`); which bytes a `GET` gets and with what status, including `If-Range` (`range_request`); `Content-Range` of a 206 answer (`content_range`) | both | Several ranges in one request are answered with the whole representation (no `multipart/byteranges`); an `If-Range` is never matched, because a resource here has no validator |
| IETF RFC 3986 §5 | Reference resolution (`url_ref`, feature `url`), through the `url` crate, with ASCII control characters refused first | convert | none known (not compared with the text) |

By design: no clock and no I/O; every timeout, schedule and bound belongs to the caller. The other modules (`backoff`, `failures`, `timeouts`, `abr`, `net`, `weighted_queue`, `mono_utc`, `connection`) implement no standard.

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | Links `std`; off gives `#![no_std]` + `alloc` | yes |
| `jiff` | no | `mono_utc` | no |
| `http-date` | no | `http_date` | implies `std` |
| `url` | no | `url_ref` | no |
| `socket2` | no | `udp_bind` | implies `std` |
| `serde` | no | `Serialize`/`Deserialize` on `ReconnectPolicy`'s parts, forwarded to `broadcast-core/serde` | no |
| `dash` | no | `range_conv` over `broadcast_dash::ByteRangeSpec` | implies `std` |

## Related crates

Depends on `broadcast-core` and `thiserror`; optional `jiff`, `url`, `socket2`, `tracing`, `serde`, `broadcast-dash`. Used by the runtimes, clients and `multimux`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. In the CI bare-metal (`no_std`) build list.

## Licence

MIT OR Apache-2.0, at your option.

[modules]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-net/docs/MODULES.md
