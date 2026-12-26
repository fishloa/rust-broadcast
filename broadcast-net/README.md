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
- Behind features: `http_date`, `url_ref`, `mono_utc`, `range_conv`, and `udp_bind`, the one applier of `UdpOptions` to a real socket.
- It moved out of `broadcast-common` so a change to a retry schedule or an HTTP helper no longer forces a major release on every parser crate.

Every module: [docs/MODULES.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-net/docs/MODULES.md).

## What it does not do

- It reads no clock and performs no I/O, except `udp_bind` under feature `socket2`.
- It chooses no number. Every timeout, schedule and bound is the caller's; `Timeouts` and `ReconnectPolicy` have no `Default`.
- No wire or syntax crate (`dvb-si`, `mpeg-ts`, `isobmff`, `transmux`, the manifest crates) depends on it; the `dep_policy` workspace guard fails CI if one does.
- It has no wire format of its own, so the workspace round-trip gate does not apply.

## Standards

| Standard | Scope | Status |
|---|---|---|
| RFC 9110 §5.6.7, §14.2, §14.4 | `http_date`, `range` and `range_request`, `content_range` | Partial: the forms the runtimes read and write |
| RFC 3986 §5 | `url_ref` | Reference: resolution through the `url` crate, ASCII controls refused |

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
