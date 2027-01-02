# broadcast-client

[![crates.io](https://img.shields.io/crates/v/broadcast-client.svg)](https://crates.io/crates/broadcast-client)
[![docs.rs](https://img.shields.io/docsrs/broadcast-client)](https://docs.rs/broadcast-client)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

One sans-IO client `Session` for live and on-demand media: auth, redirects, cookies, reconnect and retry, read-ahead and buffering decisions over TS-over-HTTP (its `tshttp` module), HLS (`hls-runtime`), DASH (`dash-runtime`), Smooth Streaming (`smooth-runtime`), RTMP play (`rtmp-runtime`), RTSP (`rtsp-runtime`), an SRT caller (`srt-runtime`) and UDP/RTP TS sources. The host performs the transport I/O (HTTP requests, a TCP connection for RTSP, a datagram socket for UDP and RTP); time is a caller-supplied monotonic `Instant`.

```toml
[dependencies]
broadcast-client = "0.11"
broadcast-core = "0.1"
url = "2"
```

The [crate-root guide](https://docs.rs/broadcast-client) has the quickstart host loop, the `How do I...` task index with an example for each task, the module map and the feature flags. The pages below hold the rest.

## Quick start

`Config::for_profile(profile, source)` builds every group from a `broadcast_core::Profile` preset; `Config::new` takes the caller's plain `*Limits`/`*Timings`/`*Bounds` literals instead, and no group has a `Default`. Open a session and run the host loop:

```rust
use broadcast_client::{Action, Config, Event, Session, SourceKind};
use broadcast_core::stage::Instant;
use url::Url;

let config = Config::for_profile(broadcast_core::Profile::Device, SourceKind::Auto);
let now = Instant::from_micros(0);
let mut session =
    Session::open(Url::parse("http://origin.example/live.ts").unwrap(), config, now).unwrap();
while let Some(action) = session.poll(now) {
    if let Action::HttpRequest { conn, .. } = action {
        // The host performs the GET, reports the head, then feeds the body bytes.
        session.on_response(conn, http::StatusCode::OK, &http::HeaderMap::new(), now);
        session.on_data(conn, &[], now);
        session.on_closed(conn, None, now);
    }
    while let Some(event) = session.next_event() {
        if let Event::Error { fatal: true, .. } = event {
            return;
        }
    }
}
```

`examples/session_loop.rs` is a complete loop over a real TS capture; `examples/dash_static.rs` plays an MPD. Every callback may produce actions and events, so drain `next_event()` after each one, not only after `poll`.

## What it does

- One `Session` over every source kind (`Config::kind`; `SourceKind::Auto` chooses by URL): `Session::poll` yields an `Action` (an HTTP request, a TCP connect, a UDP bind, a send, a close, a wake-up), the `on_*` methods report what happened with the host's monotonic `Instant`, and `next_event` yields `Event`s: `Tracks`, `Sample`, `Status`, `Buffer`, `AuthRequired`, `Damage`, `Error`.
- Shared decisions: Basic, Digest and Bearer auth (`broadcast-auth`), redirects (credentials follow only to the same authority), an origin-scoped cookie jar, custom headers, retry and backoff, `Retry-After` (including the HTTP-date forms), read-ahead backpressure, the playout gate, timeline jumps, and `Config::damage_policy` applied in one place to every source's `Damage` reports.
- Per-source behaviour for TS-over-HTTP, UDP and RTP, SRT, RTSP (RTSP 2.0 preferred when `Config::for_profile` built the configuration: the session asks the server and plays 2.0 or 1.0; `Config::rtsp_version` sets the policy, `Rtsp1Only` from `Config::new`), HLS (variant and audio rendition choice, encrypted HLS), and DASH (static and live, with the DASH-only knobs in `Config::dash`).
- `mp4_range::RangeReader`: a sans-IO HTTP byte-range driver for the `isobmff` reader; no HTTP client of its own, and no whole file requested.
- Every limit and timing is the caller's: `Config` takes plain `*Limits`/`*Timings`/`*Bounds` literals (`SessionLimits`, `SessionTimings`, `TsHttpBounds`, `TsHttpTimings`, `UdpReorderLimits`, `SrtTimings`, `DashBounds`, `DashTimings`) and none has a `Default`; `Config::for_profile(profile, source)` builds every group from its `Profile` preset. Where a page quotes a number, it is the `Server` preset's value, not one the crate chooses.

## What it does not do

- Open sockets, run a TLS stack, spawn threads or read a clock. The host executes each `Action` and reports the result back; the session never calls `Instant::now` (`tests/it/no_clock_guard.rs` bans it).
- Choose a limit or a retry count.
- Decrypt CENC/CBCS: encrypted DASH streams are refused (`UnsupportedEncryption`); encrypted HLS is `AES-128` only (`SAMPLE-AES` is `UnsupportedEncryption`).
- Fetch subtitle renditions: a `SUBTITLES` rendition is listed in `Event::Variants` but never fetched.
- Support UDP transport for RTSP, or RTP payload types other than RFC 3551 payload type 33.

## Pages

- [sources][sources]: source selection and the behaviour of each source (TS-over-HTTP, UDP and RTP, SRT, RTSP and RTSP 2.0, HLS, damage reports)
- [host contract][host]: what the host does for every `Action`, callbacks, client certificates, cookies and custom headers
- [control and DASH][control]: read-ahead backpressure, buffer events, timeline jumps, encrypted HLS, the clock and `Retry-After` dates, and DASH
- [mutation tables][mutation_tables]: the session's and the DASH source's mutants

## Standards supported

The client defers each protocol to the crate that implements it. The [sources page][sources] states each source's behaviour, and the table under [DASH][control#dash] states what is supported and what is not.

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| MPEG-2 transport stream over HTTP (`tshttp` module) | Pull session with reconnect and backoff, start and stall timers, 404 and 410 events | client | See the sources page |
| IETF RFC 8216 and RFC 8216bis, HLS (`hls-runtime`) | TS and fMP4 segments, VOD and live, variant and audio rendition choice, AES-128 encrypted HLS | client | See [Encrypted HLS][control#encrypted-hls]; subtitle renditions |
| ISO/IEC 23009-1, DASH (`dash-runtime`) | Static and dynamic MPDs | client | See the table under [DASH][control#dash] |
| MS-SSTR, Smooth Streaming (`smooth-runtime`) | Pull of live and VOD presentations | client | Protected content (refused) |
| IETF RFC 2326 (`rtsp-runtime`) and RFC 3550 (`rtp-packet`) | RTSP pull, aligned across tracks by RTCP; RTSP 2.0 (RFC 7826) preferred from `Config::for_profile` and chosen by the server's answer (`Config::rtsp_version`, `Rtsp1Only` from `Config::new`) | client | See the sources page |
| Adobe RTMP 1.0 (`rtmp-runtime`) | RTMP play | client | See `rtmp-runtime` |
| IETF draft-sharabayko-srt (`srt-runtime`) | SRT caller with passphrase encryption | client | Listener and Rendezvous roles |
| IETF RFC 3550, RFC 3551 payload type 33 (`rtp-packet`) | UDP and RTP sources with an RTP reorder buffer | client | Other RTP payload types |

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `serde` | no | `Serialize` on `TsHttpConfig`, `TracksHold`, `ReadAhead` and `ConfigError`, forwarded to `broadcast-common`, `broadcast-core`, `broadcast-net`, `transmux` and `buffering-runtime`. `TsHttpConfig` is serialize-only | no |
| `motion-imagery-metadata` | no | `transmux/motion-imagery-metadata`: a lazy typed MISB ST 0601 view of KLV samples | no |
| `test-seams` | no | Hidden hooks for this crate's own test suites. Not public API | no |

The crate is `std`-only and has no `std` feature.

## Design notes

The session design, the host contract and every decision behind it are in [`docs/broadcast-client/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/broadcast-client/DESIGN.md). The DASH path is covered by a table-driven fault matrix with an exhaustiveness guard and a livesim2 end-to-end test.

## Related crates

`hls-runtime`, `dash-runtime`, `smooth-runtime`, `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `transmux`, `rtp-packet`, `broadcast-auth` and `buffering-runtime` (the policy and protocol engines this session drives). [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0.

## Licence

MIT OR Apache-2.0, at your option.

[control]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md
[control#dash]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md#dash
[control#encrypted-hls]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md#encrypted-hls
[host]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/HOST.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/MUTATION-TABLES.md
[sources]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/SOURCES.md
