# broadcast-net 0.1.0

_Released 2026-12-04._

This is the first release of `broadcast-net`, the runtime foundation split out of `broadcast-common` (#4403) so a policy change no longer forces a new release of every parser crate. It holds backoff, timeouts, failure counting, HTTP range and date handling, URL reference resolution and socket options as data. There is no earlier version to migrate from; callers moving from `broadcast-common` need to import these modules from here. The crate has no wire format, no clock read and no I/O of its own; it is `no_std` + `alloc` with `std` by default.

## Highlights

- `abr::choose_variant` selects a variant under the caller's `Policy`; `backoff::ReconnectPolicy` and `RetrySchedule` own reconnect timing, and `RetryLimit::{Forever, AtMost(NonZeroU32)}` replaces an optional `max_attempts`. The `serde` spelling stays `max_attempts`, so config files read as before.
- `failures::FailureCounter` counts consecutive failures per resource and reaches a typed give-up verdict. `Failure`, `Attempts` and `Verdict` are shared by `broadcast-client`, `dash-runtime` and `smooth-runtime` (#4243).
- `timeouts::Timeouts` has no `Default`; the old 10 s / 10 s / 30 s / 10 s numbers now live in the applications that used them. `ReconnectPolicy` likewise requires the caller's schedule.
- `range::range_header` renders the `Range: bytes=` value of a `broadcast_core::range::ByteRange`; an empty range or one past `u64` is a typed `InclusiveRangeError`. `range_request::select` matches `bytes=` case-insensitively (RFC 9110 §14.1, #4469).
- `udp_bind` (feature `socket2`) is the one place `UdpOptions` becomes a real socket: `bind_udp`, `check_udp` and `recv_buffer_size` are shared by `dvb-stream`, `srt-runtime`, `media-doctor` and `multimux` (#4664).
- `canonical::decimal` accepts only the canonical spelling of a number in a resource name, so `seg-+5` and `seg-005` do not alias `seg-5` (#4622).
- `url_ref` resolves relative references and refuses a `file:` base whose later segment looks like a Windows drive letter, where the `url` crate tripped an assertion (#4713).
- `range_conv::byte_range_from_spec` (feature `dash`) resolves a closed `broadcast_dash::ByteRangeSpec` against a total length without making `broadcast-dash` depend on this crate.
- Two examples (`retry_schedule`, `byte_range`) and a fuzz target (`broadcast_net_text`) cover the policy, range, date and URL paths.

```rust
use core::num::NonZeroU32;
use core::time::Duration;
use broadcast_net::backoff::{ReconnectPolicy, RetryLimit, mix_seed};

let at_most_five = NonZeroU32::new(5).expect("five is non-zero");
let policy = ReconnectPolicy::doubling(
    Duration::from_millis(500),
    Duration::from_secs(8),
    RetryLimit::AtMost(at_most_five),
);
let schedule = policy
    .backoff
    .schedule(mix_seed(0xB0AD_CA57))
    .expect("the bounds are valid");
```

## Breaking changes and migration

No published `broadcast-net` exists. The relevant migration is from the modules that used to live in `broadcast-common` and in `broadcast-client`: import them from `broadcast_net` (no re-export remains), and see `docs/history/MIGRATION-2026-12.md` sections 1, 4 and 7.

- `timeouts::Timeouts` and `backoff::ReconnectPolicy` have no `Default`; pass the numbers you previously inherited. `UdpOptions`, `abr::Policy` and `abr::Variant` keep `Default` because they choose no timing or size.
- `ReconnectPolicy::new(backoff, limit)` and `doubling(initial, max, limit)` take `RetryLimit`; `with_max_attempts` is `with_limit` and the field is `limit`.
- `http_date::date_to_epoch_us` is deleted: `parse_http_date(&str)` is the one reader and the `http-date` feature no longer pulls in `headers` or `http`.
- `FailureCounter::retain` forgets resources a predicate rejects; the counter's `Failure<S>` record is `Recorded<S>` and `Failure` now names the shared fetch observation (`Status(u16)`, `Transport`, `Timeout`, `TooLarge`).
- `MonoUtc` maps between clocks in nanoseconds; `WallClock` and `Anchor` are not carried over.
- `mono_utc::MonoUtc` needs feature `jiff`, `http_date` needs `http-date`, `url_ref` needs `url`, `udp_bind` needs `socket2`, and `range_conv` needs `dash`.
- The crate follows the `broadcast-core` 0.1 contract: shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, `stage::Instant` counts nanoseconds and `Damage` uses `broadcast_core::ids::TrackId` with `with_*` builders.

## Fixed

- **URL reference resolution** (#4713): `url_ref::resolve` refuses a `file:` base whose last path segment beyond the first looks like a Windows drive letter (`file:///a/p:`). The `url` crate's join tripped an assertion in debug builds and kept the segment in release builds (`file:///a/p:/b` for a parent-directory reference). Found by the `dash_base_url` fuzz target.

## Full changelog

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

---

Published from tag `broadcast-net-v0.1.0`.
