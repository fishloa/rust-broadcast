# broadcast-net modules

[broadcast-net README][crate-readme] · [docs.rs](https://docs.rs/broadcast-net)

| Module | What it is |
|---|---|
| `backoff` | `RetrySchedule`, `BackoffSteps`, `RetryLimit`, `ReconnectPolicy`: bounded, jittered reconnect delays; the one retry/give-up owner |
| `canonical` | `decimal`: a number from a resource name only in its one canonical spelling (no sign, no leading zero) |
| `connection` | `Connection`, `Action`: the engine contract (`docs/ENGINES.md`); one byte-stream connection driven by a host |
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

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-net/README.md
