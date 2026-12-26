# Changelog

All notable changes to `multimux-cli` will be documented in this file.

## [Unreleased]
### Changed

- Superseded by `cargo install multimux`: the program moved into the `multimux` crate and this crate is a thin wrapper that builds it with the same `tls`, `whip` and `whep` features (all default), so an update keeps working. It holds no code of its own. Cargo refuses to install either while the other is installed: `cargo uninstall multimux-cli` first.

### Added

- Features `tls`, `whip` and `whep`, all default, passing on to `multimux`: the installed program now runs a `whip` input and a `whep` output (#5274). `--no-default-features` builds without WebRTC and TLS.

- Builds against `multimux` 0.25 (`broadcast-client` 0.11).

### Fixed

- `--rtsp-push rtsps://...` runs over TLS with the server's certificate verified; it went out over plain TCP (#5227, in `multimux`).

## [0.22.0] - 2026-12-19
### Changed

- Built against `multimux` 0.24.0, whose push API changed; the CLI itself is unchanged apart from the flag below.

### Added

- `--udp-push <URL>` quick-start flag: pushes the route's MPEG-2 TS to `udp://host:port` (raw TS) or `rtp://host:port` (RFC 2250 RTP) as a `udp_push` output (issue #5018).

## [0.21.1] - 2026-12-17
### Changed

- Builds against multimux 0.23.1, whose `MultimuxError::config_invalid` takes `impl Into<String>`: the quick-start error passes its message as a `&str`. No behaviour change.

## [0.21.0] - 2026-12-08

### Changed
- Now depends on `multimux` 0.23 (was 0.22), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.20.0] - 2026-12-04
### Breaking

- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- A route's `dvr` object in `--config` JSON accepts the recorder policy
  fields multimux now takes from configuration (`store_retries`,
  `index_cache_entries`, `index_cache_segments`, `lock_retry_first_ms`,
  `lock_retry_max_ms`, `final_poll_attempts`, `catchup_concurrent_scans`). A
  config file without them keeps the values the library used before.

## [0.19.0] - 2026-11-22
### Breaking

- Builds against `multimux` 0.21. A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own diff, so the CLI moves a minor with it; its flags, config schema and output are unchanged.

## [0.18.0] - 2026-11-17

### Changed
- Dependency/epoch bump only (follows multimux); no functional change.

## [0.17.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows multimux); no functional change.

## [0.16.0] - 2026-11-14
### Changed
- Dependency/epoch bump only (follows multimux); no functional change.

### Dependencies
- Sibling dependencies move to new caret epochs: `multimux` 0.17 -> 0.18.

## [0.15.0] - 2026-11-08
### Dependencies
- Sibling crates move to a new epoch: `multimux` 0.16 -> 0.17. The `Cargo.toml` requirement names the new version; no other manifest change.

## [0.14.0] - 2026-11-07
### Documentation
- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `multimux` 0.15 -> 0.16. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.13.0] - 2026-11-03

### Changed
- Builds against `multimux` 0.15 (was 0.14); no functional change in this crate.

## [0.12.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`multimux` 0.13 -> 0.14). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Changed
- The single-route quick start now sets the new `multimux` route fields explicitly (`ts_hls_cut`, `ts_hls_idr_fallback`, `declared_bandwidth_bps`, `audio_renditions`, `audio_rendition_sources`, `closed_caption_overrides`, `audio_profiles`, `subtitles`) at their `multimux` defaults, so the CLI builds against the new route model. No new flag; no change for `--config` routes.
- Quick-start routes have `subtitles: true`, so DVB teletext subtitle pages are published as WebVTT renditions (`multimux` #1588).

## [0.11.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires multimux 0.13)
- Builds against new caret epochs of workspace siblings (`multimux` 0.12 -> 0.13). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff.

## [0.10.0] - 2026-10-13

### Changed
- Dependency epoch bump: `multimux` 0.11 → 0.12 (persistent per-connection TS muxer for SRT/RTSP push, fixed DASH `startNumber`, see the multimux 0.12.0 note). No CLI change.

## [0.9.0] - 2026-10-05

### Changed
- Built on `multimux` 0.11.0, which carries WHIP/WHEP, push-output, RTP-input and route/output-
  auth security fixes (some via webrtc-runtime 0.2.0) — including the
  single-publisher rule for concurrent RTMP/WHIP ingest, startup warnings for unauthenticated
  ingest routes, and stale (rather than silently re-prompted) Digest challenges; see its release
  note. No CLI changes.

- The `0.9.0` entry below says "No CLI changes", which understates it: the
  `multimux` 0.11 breaking changes alter what the CLI's `--config` / flag-built
  routes accept and serve. A config that worked on `0.8.x` may now be
  rejected, or serve differently:
  - **Route names** must be a single safe path segment (`[A-Za-z0-9._-]`, not
    `.`/`..`, at most 255 bytes), and names differing only in case collide.
  - **SRT push URLs** are validated at startup: a missing host, a `mode`
    other than `caller`, a `passphrase`, an out-of-range `latency` or an
    unbracketed IPv6 authority is an error; `streamid`/`latency` query
    parameters are now applied rather than treated as part of the address.
  - **Reconnect/timeout validation is stricter**: a zero backoff, an
    `initial_backoff_ms` above `max_backoff_ms`, a backoff over 24 h, or an
    `ingest_connect_timeout_secs`/`ingest_read_timeout_secs` outside
    `(0, 86400]` (or non-finite) is a config error; a non-finite or
    non-positive `target_duration_secs` is rejected too.
  - **Two outputs mounting the same manifest path** are rejected (multiple
    push/`custom`/`whep` outputs on one route remain valid).
  - **Smooth Streaming manifest shape changed** (per-`StreamIndex` timelines,
    real `QualityLevel@Bitrate`, no HEVC); clients keyed on the old values
    must be updated.
  - **Resources are instance-named**: init/segment/part URIs now carry a
    per-origin instance token and only those are cached `immutable`; a route
    restart renames them.
  - New output-visible behaviour: CORS preflight allows `Authorization`, and
    the global concurrency bound answers `503` + `Retry-After`.

## [0.8.0] - 2026-08-14

### Changed

- Build against `multimux` 0.10 (was 0.9), which adds the `file` input scheme —
  a local media file as a route source, identified with `container-probe`,
  paced to wall clock, with optional looping.

  Minor rather than patch **because the caret epoch moved**. A published 0.7.x
  requiring `multimux ^0.9` alongside a 0.7.y requiring `^0.10` would put two
  incompatible epochs in one compatibility bucket, so a `cargo update` within
  `0.7` could silently change which `multimux` a consumer resolves. Every
  published bucket stays epoch-pure (`docs/RELEASE-AUDIT.md` §2). The rule is
  machine-checked by `tools/check-published-dep-consistency.py`, which is what
  caught this: the bump was missed when the rest of the wave was staged.

  No CLI surface changed — same flags, same config schema. `file` routes are
  configured through `--config`, which hands routes to `multimux` unaltered.

## [0.7.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.6.0] - 2026-08-07

### Added
- `--srt-push <URL>`, `--rtmp-push <URL>`, `--rtsp-push <URL>` — push
  outputs for relaying ingested media to downstream servers (#744).

### Changed
- Requires `multimux` 0.8 (push re-egress outputs).

## [0.5.0] - 2026-08-05

### Changed

- Requires `multimux` 0.7, which gained MPTS ingest (#906), mid-stream track
  additions (#781), Smooth Streaming output (#742), and DVR archive (#746).
  **No change in this crate itself** — the bump propagates `multimux`'s
  pre-1.0 caret boundary (`^0.6` -> `^0.7`) so a consumer cannot end up with
  two `multimux` copies in one graph.

## [0.4.0] - 2026-08-02

### Changed

- Requires `multimux` 0.6, which gained the runtime admin API (#749),
  signed-URL egress auth (#747) and classic MPEG-TS HLS output (#887).
  **No change in this crate itself** — the bump propagates `multimux`'s
  pre-1.0 caret boundary (`^0.5` -> `^0.6`) so a consumer cannot end up with
  two `multimux` copies in one graph.

## [0.3.1] - 2026-07-30

### Fixed
- Floor `multimux` to `0.5.1`. The `^0.5` bucket also contains 0.5.0,
  which is built against `media-plane` 0.1.0, so a consumer could resolve
  two `transmux` minors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [0.3.0] - 2026-07-28

## [0.2.1] - 2026-07-26

### Changed
- Bump the `multimux` dependency to 0.4 (adds the RTMP push ingest input; no
  CLI surface change).

## [0.2.0] - 2026-07-21

### Added
- `--outputs <LIST>` — comma-separated delivery protocol(s) for the
  single-route quick start (`llhls`, `dash`; defaults to `llhls`, preserving
  existing invocations unchanged), and a `--dash` shorthand for `--outputs
  llhls,dash` (issue #663 P4 "ingest-once, many-outputs"). Ignored when
  `--config` is used — a config file sets `outputs` per route.
- `tracing-subscriber` process-wide subscriber init (`fmt` + `EnvFilter`,
  `RUST_LOG`-overridable, default `info`, written to stderr): the `multimux`
  library only ever emits `tracing` events and never installs a subscriber
  itself, so the CLI now owns that (the top-level fatal-error report stays a
  plain `eprintln!` so it is never swallowed by a log filter).

### Changed
- Depends on `multimux` 0.3 (config-driven multi-input/multi-output hub, was
  the RTSP-pull/LL-HLS-only 0.2): the single-route quick start now builds a
  `multimux::config::InputSpec::Rtsp` (with no config-supplied `auth`) rather
  than the old flat `rtsp_url` field. A CLI-invalid config now reports via
  `MultimuxError::ConfigInvalid { field, reason }` instead of the old
  stringly `MultimuxError::Config`.

## [0.1.0] - 2026-07-16

### Added
- Initial release: the `multimux` CLI binary, extracted from the `multimux`
  crate (which is now a library). `--config <FILE>` (JSON routes) or the
  single-route quick start `--rtsp <URL> --name <NAME>`, plus `--bind`,
  `--target-duration`, `--part-ms`, `--window`.
