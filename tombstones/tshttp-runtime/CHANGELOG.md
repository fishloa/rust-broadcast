# Changelog

## [0.3.0] - 2026-12-04

### Deprecated

- Final tombstone release. `tshttp-runtime` moved to `broadcast-client`; its TS-over-HTTP source is configured through `broadcast_client::Session` and `broadcast_client::TsHttpConfig`. This release contains no code or dependencies, only migration documentation so the crates.io page points to the new home.

## [Unreleased]

### Documentation

- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).

### Changed

- `TsHttpPolicy::on_error` delegates to `on_eof` (the two bodies were identical).

## [0.2.0] - 2026-11-03

### Changed
- The `live_loop` example is now `tshttp_loop`: its name collided with `buffering-runtime`'s `live_loop`, and cargo warned about the clashing output file in a workspace build.
- Builds against `transmux` 0.29 (was 0.28); no functional change in this crate.

## [0.1.0] - 2026-11-01
### Added

- `TsHttpClient::set_retry_after` / `TsHttpPolicy::set_retry_after`: a server-requested delay (milliseconds) that raises the next reconnect wait to at least that long; consumed by that failure, cleared by a successful response.
- `TsHttpPolicy` (`policy` module): the demux-free policy core of the session (every transition of `docs/tshttp-runtime/DESIGN.md`), driven by `on_response`/`on_bytes(len, now, sampled)`/`on_sample`/`on_eof`/`on_error`/`reconnect`/`poll_timeout[_with]`, plus `accepts_bytes`, `is_ended`, `is_finite`, `open_count` and `push_event`. `TsHttpClient` is now this core plus a `StreamingTsDemux`; its public API and behaviour are unchanged. Covered by `tests/policy_core.rs`, which drives both over a real fixture and requires identical decisions.
- `tshttp-runtime` 0.1.0: sans-IO TS-over-HTTP pull session client.
  - `TsHttpClient` with `poll`/`on_response`/`feed`/`on_eof`/`on_error`/
    `reconnect`/`poll_timeout`/`next_deadline`/`poll_event`.
  - `Config`, `Action`, `Event`, `StarveKind`.
  - `no_std` + `alloc`; caller-supplied millisecond time.
- `Config::validate()` / `ConfigError`, `Config::clamped()`, `Config::min_reconnect_interval_ms`; `TsHttpClient::new` uses the clamped config.
- Behaviour of the session, all covered by `tests/`:
  - A zero `backoff_ms` entry is rejected by `Config::validate` (`ConfigError::ZeroBackoffEntry`) and raised to 1 ms by `Config::clamped`, so the session can never reconnect in the same instant.
  - `next_deadline` never returns a time in the past after the first stall notice, and bytes arriving after a notice restart the notice schedule; catch-up emits at most one `StallNotice` per `poll_timeout` call, with saturating arithmetic.
  - The start timer runs from `Open` (T20): a server that accepts but never sends headers is aborted and retried after `start_timeout_ms`.
  - A server that sends a sample and closes immediately cannot cause a reconnect spin: `Config::min_reconnect_interval_ms` (default 1000) spaces opens after a short played-then-ended connection; long-lived streams still reconnect with 0 ms.
  - A `206` whose `Content-Range` last byte is not below the total, and any finite response with a `Content-Encoding` other than identity, are treated as live, not finite.
- `Event` implements neither `PartialEq` nor `Eq` (the `Event::Demux` payload has no structural equality) and, with `serde`, serializes only.
