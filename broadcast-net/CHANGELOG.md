# Changelog

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.2.2] - 2027-01-01
### Added

- `connection`: the engine contract of `docs/ENGINES.md` (#5315): `Connection` (one byte-stream connection a host drives: `on_data`, `on_closed`, `on_deadline`, `poll(now)`, `next_event`, `next_deadline`, `queued`) and `Action<B = Vec<u8>>` (`Send`, `PauseRead`, `ResumeRead`, `Close`), `no_std` + `alloc`, with the rules and a small line-based echo engine and its loop in the module docs. `on_data` returns nothing and `Connection` has no `Error` type: a fact cannot be refused, and input to an engine that is not connected or has ended is ignored.
- `driver` (feature `driver`, pulls `tokio`): `Driver<S, C>`, the one tokio driver of any `Connection` over any `AsyncRead` + `AsyncWrite` stream: owns the stream and the engine, writes with a no-progress bound, reads while it writes, waits for `next_deadline`, honours `PauseRead`/`ResumeRead`, closes in order within the bound, cancels at any await without losing a byte (the write resumes at its offset), reports a read or write error as `on_closed` and returns it. `DriverConfig` presets and bounds. What has arrived is heard before the clock: a deadline that has passed is served only after a non-blocking read of what is ready (and its `on_data`), and a write that made no progress gets one more chance to be taken before it fails. Reading, writing and timers take turns so a source that never pauses starves neither a write nor a timer; after a write error the stream is still read to its end, every byte fed to the engine, bounded by the engine's deadline and `DriverConfig::write`, before the error is returned. What the engine queued before `Close` is written whole, also to a peer that has ended its own side. `Driver::poll_now` polls the engine once at the driver's clock without waiting. `DriverError` is `UnwindSafe` and `RefUnwindSafe` (its transport error is a `std::io::Error`, which is not), so the driven engines keep those auto traits (#5315).
- `driver::close_gracefully`: the graceful end of a stream, used wherever a host closes: shut the write side, then read and throw away what the peer sends until it closes, all within the bound. A socket dropped with unread answers is reset, which destroys media in flight; `Driver` takes it when the engine gives `Close`, and `Driver::config` gives the host its bounds (#5315).
- `connection::Outbox<E, B = Vec<u8>>` and `connection::Phase` (`Idle`, `Open`, `Ended { close }`, `Closed`): what a byte-stream engine has queued to send (`push_send`, `queued`) and to tell (`push_event`, `next_event`), and the life of its connection (`open`, `end`, `end_by_host`, `poll`). `poll` gives the sends, then `Action::Close` once the events are read; `end_by_host` drops the queue and tells the end once, or only cancels a `Close` the engine had already earned. The queue that `rtmp-runtime` and `rtsp-runtime` each kept, now written once (#5348).

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- `udp_bind::bind_udp`: on Linux a socket that joined an IPv4 or IPv6 multicast group now turns `IP_MULTICAST_ALL` (or `IPV6_MULTICAST_ALL`) off, which defaults to on there. Before, two groups on one port were mixed: the reader of group A received group B's packets too. The option does not exist elsewhere, and a kernel too old to know it (`ENOPROTOOPT`) is treated as one without it (#4955).

## [0.2.1] - 2026-12-19
### Added

- `net::UdpOptions::send_ttl` (`with_send_ttl`), the multicast TTL (IPv4) or multicast hop limit (IPv6) only, never the IPv6 unicast hop limit, and `UdpOptions::send_interface` (`with_send_interface`), applied by `udp_bind::bind_udp` as the outgoing multicast interface (`IP_MULTICAST_IF` / `IPV6_MULTICAST_IF`). `UdpOptions::validate_send_interface` refuses a system interface name (`SendInterfaceError::Name`) or a kind of the other address family (`SendInterfaceError::Family`) with a typed error; the bind returns it as `InvalidInput` (issue #5018).

## [0.2.0] - 2026-12-08
### Changed

- Technically breaking: `timeouts::Timeouts::new` is crate-private. Build `Timeouts` with `Timeouts::for_profile(profile)` (now `const fn`) and its `with_*` setters.

## [0.1.1] - 2026-12-05

### Added

- `backoff::RetrySchedule`, `backoff::ReconnectPolicy` and `timeouts::Timeouts` carry `for_profile(broadcast_core::Profile)` presets (#4766, #4775). `ReconnectPolicy::with_backoff`, `RetrySchedule::with_seed` and the checked `RetrySchedule::with_max` replace one part of a preset; the `serde` spelling of `ReconnectPolicy` is unchanged (`max_attempts`, with `null` or an absent key meaning forever).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.1.0] - 2026-12-04
This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Fixed

- `url_ref::resolve` refuses (as `Error::Parse`) a `file:` base whose last path segment beyond the first looks like a Windows drive letter (`file:///a/p:`): the `url` crate's join trips an assertion in its parser there (debug builds) and in a release build returns a URL that keeps the segment (`file:///a/p:/b` for a parent-directory reference). Found by the `dash_base_url` fuzz target (#4713).

### Added

- `range::range_header(ByteRange)` renders the `Range: bytes=` value of `broadcast_core::range::ByteRange`, the one resolved byte-range type (the former `ByteSpan` is not carried over from `broadcast-common`); an empty range, or one whose last position does not fit a `u64`, is a typed `InclusiveRangeError` and is never rendered as a request. `range_request::Selection::Partial` carries a `ByteRange`, and `Selection::bytes` answers `None` for an empty partial span so `over` serves the whole representation. (#4672)
- `udp_bind` (feature `socket2`): `bind_udp(addr, &UdpOptions)`, `check_udp` and `recv_buffer_size`, the one applier of `UdpOptions` to a real socket, moved from `dvb_stream::udp` so `srt-runtime`, `media-doctor`, `multimux` and `dvb-stream` share it without depending on each other (#4664).
- `canonical::decimal`: parse a number from a resource name only in its one canonical spelling, so `seg-+5` and `seg-005` do not alias `seg-5` (#4622).
- Two examples (`retry_schedule`, `byte_range`) and a fuzz target (`broadcast_net_text`: `Content-Range`, `Range` selection, HTTP-date and URL-reference parsing).
- Moved from `broadcast-common`: `abr`, `backoff`, `net`, `timeouts`, `range`, `range_request`, `content_range`, `weighted_queue`, `http_date` (feature `http-date`) and `url_ref` (feature `url`), with their tests and docs. The unreleased additions they carried there come with them: `range_request::select` matches the `bytes=` unit without regard to case (RFC 9110 §14.1, #4469), `url_ref::same_origin` (#4437) and `weighted_queue::WeightedQueue`.
- `mono_utc::MonoUtc` (feature `jiff`): moved from `broadcast_common::time`; the `WallClock` and `Anchor` aliases are not carried over.
- `failures` (`FailureCounter`, `Attempts`, `Verdict`, `verdict`): moved from `broadcast-client`'s private `source::fetch::failures` and made generic over the resource key and the recorded status, so `broadcast-client`, `dash-runtime` and `smooth-runtime` count consecutive failures and reach a give-up verdict through one implementation. Each caller still supplies its own limit.
- `range_conv::byte_range_from_spec` (feature `dash`): the resolved `broadcast_core::range::ByteRange` of a closed `broadcast_dash::ByteRangeSpec`, so `broadcast-dash` needs no dependency on this crate. The HLS sub-range conversions are not carried: `hls-runtime` resolves sub-ranges itself, with the per-resource continuation an omitted offset needs.

### Changed

- `failures::Failure` is now the shared fetch observation (`Status(u16)`, `Transport`, `Timeout`, `TooLarge`), moved from `dash-runtime` so the HLS and DASH engines take one type; the counter's `Failure<S>` record is renamed `Recorded<S>`. `FailureCounter::retain` forgets the resources a predicate rejects (#4243).
- `timeouts::Timeouts` and `backoff::ReconnectPolicy` have no `Default`: the 10 s / 10 s / 30 s / 10 s timeouts and the 1 s to 30 s reconnect schedule were library-chosen numbers. The applications that relied on them (`multimux`) now hold them; every other caller passes its own. `UdpOptions`, `abr::Policy` and `abr::Variant` keep `Default`: they carry no timing or size (`None` leaves the OS default, or no filter).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `MonoUtc` maps between the clocks in nanoseconds.
- `http_date::date_to_epoch_us` is deleted: it took a `headers::Date`, so a `headers` release was a release of this crate. `parse_http_date(&str)` is the one reader; the `http-date` feature no longer pulls in `headers` or `http`.
- `backoff::RetryLimit` (`Forever` or `AtMost(NonZeroU32)`) replaces `ReconnectPolicy::max_attempts: Option<NonZeroU32>`: `ReconnectPolicy::new(backoff, limit)` and `doubling(initial, max, limit)` take it, `with_max_attempts` is `with_limit`, and the field is `limit`. With `serde` it is still spelled `max_attempts` (`null` or absent for `Forever`), so a config file reads as before.

First release: the runtime foundation split out of `broadcast-common` (#4403). Each module keeps its history in git (moved with `git mv`).
