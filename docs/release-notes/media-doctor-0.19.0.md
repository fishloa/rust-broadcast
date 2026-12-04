# media-doctor 0.19.0

_Released 2026-12-04._

This release follows `media-doctor` 0.18.0 and is breaking. The checker now reads TS and MP4 captures one packet or byte range at a time, takes every parse and finding cap from the caller, and uses `isobmff::Mode::Strict` so a validator sees a fault instead of accepting a repaired file. The `motion-imagery-metadata` plug-in is removed until after the release. Upgrade for bounded-memory analysis and strict MP4 checking; plan a configuration change for the new caps.

## Highlights

- **Bounded container reads.** `PmtStreamCollector`, `DiagnosticRunner` and `ContainerCodecChecker` replace whole-buffer entry points; `check_mp4_file` drives `Mp4Demux::seekable` with bounded reads. Fixture findings are byte-identical.
- **Strict MP4 reads.** Every MP4 read asks for `isobmff::Mode::Strict`, so a fault is reported rather than quietly repaired past.
- **Shared HLS/DASH parsing.** `PlaylistSignature` and `PlaylistLines` from `broadcast-hls` replace the local classifier and line re-parser; findings are unchanged.
- **Plug-in path in the library.** `payload::registry` and `payload::{decode_ts, decode_mp4}` decode one data-track sample at a time, and `check --plugin <name>` prints the values; no plug-in is compiled in until the removed metadata one returns.
- **Capped reports.** `Report::with_cap(cap)` keeps the first findings and folds the rest into one `Suppressed` entry per rule, while totals still count every finding.

```rust
use media_doctor::Report;

let mut report = Report::with_cap(10_000);
```

## Breaking changes and migration

**Whole-buffer APIs (#4560, #4357, #4377, #4489).** `run_all`, `Diagnostic::run`, `PmtStreamIndex::from_ts` and `check_container_codec` are behind the non-default `test-support` feature; use `DiagnosticRunner`, `PmtStreamCollector` and `ContainerCodecChecker` fed a packet or demux event at a time. `Diagnostic::scan` builds the incremental pass; `run` remains a default method for a caller already holding a buffer. `Report::new()` and `Report::default()` are gone: build `Report::with_cap(cap)` and pass the cap to `DiagnosticRunner::new`. `check_hls_playlist` and `check_dash_mpd` take caller parse limits, `check_playlist` is deleted, and validators read under explicit `broadcast_hls::limits::Limits` / `broadcast_dash::limits::Limits`.

**Caller-supplied bounds (#4583, #4560, #4378).** `WatchState::new(WatchLimits { si_gate_capacity, conformance_keys })`, `Scte35Check::new(TrackerLimits)` and `FpsCadenceCheck::new(limits)` replace built-in numbers. `payload::{TsPayloadDecoder, decode_ts}` and `check_container_codec`, `check_mp4_file` and `payload::decode_mp4` take the TS demux and `isobmff::Limits`. `metrics_server::MetricsServerConfig` has no `Default` and `serve` takes a shutdown future with `bytes::Bytes` exposition.

**Moved and removed surfaces.** `payload::{PayloadRegistry, PayloadValue}` are no longer re-exported: import them from `transmux`, with `PayloadValue` re-exported here for plug-in authors. NAL and Annex B helpers come from `broadcast-bitstream`. The `motion-imagery-metadata` feature and `st0601` module are removed (#4266). The crate no longer depends on `dvb-stream`; `udp::bind_udp` and `udp::recv_buffer_size` call `broadcast_net::udp_bind` (#4664). `Parse`, `Serialize`, `stage::Instant`, `Demand`, damage and error kinds follow `broadcast-core` 0.1, with `#[non_exhaustive]` struct-like error variants.

## Fixed

- **Ciphertext (#4599):** scrambled TS packets and protected samples are not fed to PES, SPS, key-frame and codec-signalling diagnostics.
- **DASH citations:** the validator cites ISO/IEC 23009-1:2026 Tables 3, 10 and 24, and a duration-pattern `S` without `@d` ends the running end time.

## Full changelog


### Changed

- The CLI's TS demuxer delivers a damaged access unit flagged instead of dropping it: an analysis tool wants every unit (#4717).
- The CLI's TS demuxer holds 512 programmes, 2048 elementary PIDs and 64 MiB of in-progress PES buffers across all PIDs.
- `watch` bounds the conformance monitor's wire-keyed tables at 1024 keys (#4365).
- the SI demux gate capacity is now this application's own constant (65 536, unchanged behaviour) since dvb-si no longer defaults it (#4384).
- `payload::PayloadValue` is re-exported, so a plug-in author outside this
  crate can name the value type a decoder returns.
- Every MP4 read asks for `isobmff::Mode::Strict`: a validator must see the
  fault, not carry past it. The readers are best effort by default now, so
  without this the checks would quietly accept a file a player would repair.
- The HLS validator classifies a playlist with `broadcast_hls::PlaylistSignature` and reads its `#EXTM3U`, `#EXT-X-TARGETDURATION` and `#EXTINF` lines through `broadcast_hls::PlaylistLines`; its own classifier and line re-parser are gone. Findings are unchanged (#4451).

### Added

- Follows `scte35-splice`: `TrackerLimits::max_open_events` is a `NonZeroUsize` (#4702).
- The `mediastreamvalidator` oracle runs against fMP4 HLS written by FFmpeg and Bento4 (`fixtures/mp4/cmaf-tools/`) and against this workspace's CMAF-HLS output from a B-frame MP4 (macOS only, skipped elsewhere) (#4548).
- `media-doctor check --max-findings <N>` (default 10000, `cli::DEFAULT_MAX_FINDINGS`): the `Findings:` totals still count every finding, the list shows the first N and a summary line per rule.
- `PmtStreamCollector`/`PmtStreamIndex`, `DiagnosticRunner` and the streaming `AccessUnitScanner`, so a transport-stream check reads one packet at a time: `media-doctor check` now runs its two passes (PMT discovery, then the diagnostics) in bounded memory instead of `fs::read`-ing the capture. TS findings on every committed fixture are unchanged (pinned by `tests/it/cli_routing.rs`).
- `payload::TsPayloadDecoder`, the incremental half of `payload::decode_ts`.
- `check --plugin <name>` decodes each data-track sample through a compiled-in payload plug-in and prints the decoded values per sample. An unknown name is a usage error listing the compiled-in plug-ins (none is compiled in at present), and with `--json` the decoded values go to stderr so the report on stdout stays a JSON document.
- `payload::registry` and the `payload::{decode_ts, decode_mp4}` drivers, so the CLI's plug-in path is library code: TS is driven through `StreamingTsDemux` and MP4 through `Mp4Demux`'s byte-range demands, decoding one sample at a time.
- `check_mp4_file(file, len, report)`, the streaming container check: it drives `transmux::mp4_demux::Mp4Demux::seekable` with bounded reads over an open file (never holding it whole) and feeds `ContainerCodecChecker`, the incremental form of `check_container_codec`. The `check` subcommand opens an MP4 and streams it this way, with no `fs::read` on that path, so a large file is checked in bounded memory. Findings on every committed MP4 fixture are unchanged (pinned by `tests/it/mp4_report_digest.rs`).

### Fixed

- TS scrambled packets are no longer fed to the PES, SPS, key-frame and codec-signalling diagnostics, and the AVC/HEVC length-prefix check skips protected samples: neither reports a finding parsed from ciphertext (#4599).
- The DASH validator's citations are ISO/IEC 23009-1:2026 (Tables 3, 10, 24), and an `S` that names a duration pattern (no `@d`) ends the running end time instead of being timed with a duration it does not have.

### Breaking

- `media-doctor` no longer depends on `dvb-stream`: `udp::bind_udp` and `udp::recv_buffer_size` call `broadcast_net::udp_bind`, and the `net` feature enables `broadcast-net/socket2` (#4664).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Scte35Check` is built with `Scte35Check::new(TrackerLimits)` and `WatchLimits` gains `scte35: TrackerLimits`; the open-event bound (1024) is the caller's (#4583).
- `payload::{PayloadRegistry, PayloadValue}` (re-exports of `transmux::payload`) are deleted: import them from `transmux`.
- `metrics_server::serve` takes its shutdown as a future (`impl Future<Output = ()> + Send + 'static`) instead of a `tokio_util::sync::CancellationToken`, and the exposition type is `bytes::Bytes` rather than hyper's re-export, so no pre-1.0 type is in its signature.
- `WatchState::new(si_gate_capacity)` takes the SI demultiplexer's version-gate capacity (was 65 536 chosen in the library) and `Default` is removed; the binary holds the number (#4560).
- `WatchState::new` takes a `WatchLimits { si_gate_capacity, conformance_keys }` instead of the bare gate capacity: the conformance monitor's wire-keyed timer bound (1024) was library-chosen and is now the caller's (#4583).
- The whole-buffer entry points `run_all`, `Diagnostic::run`, `PmtStreamIndex::from_ts` and `check_container_codec` are behind the new non-default `test-support` feature (test-only); the public forms are `DiagnosticRunner`, `PmtStreamCollector` and `ContainerCodecChecker` fed a packet or demux event at a time (#4560).
- `check_hls_playlist(text, report, limits)` and `check_dash_mpd(text, report, limits)` take the caller's parse bounds (they read with `usize::MAX` before); `check_playlist` (a duplicate of `check_hls_playlist`) is deleted. `metrics_server::MetricsServerConfig` has no `Default`, `DEFAULT_MAX_CONNS` or `DEFAULT_IO_TIMEOUT`, and `new` takes the accept-error pause; the binary holds the numbers (#4560).
- The HLS and MPD validators read under their own relaxed `broadcast_hls::limits::Limits` and `broadcast_dash::limits::Limits` (nothing is too large to validate) now that the parse limits have no library default (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403).
- The `motion-imagery-metadata` feature, its optional `misb` dependency and the `st0601` module are removed, so `check --plugin motion-imagery-metadata` no longer exists and no plug-in is compiled in: one graph may hold one `broadcast-common`, and the `motion-imagery-metadata` crate moves with it. The generic `payload` registry and `check --plugin` stay. The feature returns after the release (#4266).
- `check_container_codec`, `check_mp4_file` and `payload::decode_mp4` take the caller's `isobmff::Limits`; the `media-doctor` binary holds today's values (#4377).
- `Report::new()` and `Report::default()` are gone: `Report::with_cap(cap)` is the only constructor and the cap is the caller's. A capped report keeps its first findings and folds the rest into one `Suppressed` entry per rule (first location, last location, count). `DiagnosticRunner::new` takes the cap of each diagnostic's report as a third argument. `compliance-probe`'s `run_structural_checks` takes `max_findings` (#4357).
- `FpsCadenceCheck::new(limits)`, `payload::TsPayloadDecoder::new(limits, ..)` and `payload::decode_ts(ts, limits, ..)` take the TS demux bounds (`transmux::TsDemuxLimits`); the CLI uses no PES ceiling, 4 MiB per PID, 64 MiB across PIDs and 4 MiB unattributed (#4378).
- The NAL and Annex B helpers (`NalCodec`, `nal_unit_type`, `is_keyframe_nal`, `iter_annexb_nals`, `iter_length_prefixed_nals_with`) now come from `broadcast-bitstream`, the new codec-bitstream layer below the muxing hub; the crate gains that dependency.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Diagnostic` now builds an incremental pass (`scan(&self, pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan>`) instead of requiring a whole-buffer `run`; `run(&self, ts: &[u8], report: &mut Report)` stays as a default method over that scan, so a caller holding a buffer is unchanged. A diagnostic whose scan reads the PMT-declared stream set overrides `needs_pmt_streams`.
- `ContainerCodecChecker::sample_entries` takes the `&isobmff::Limits` the `moov` is read under.

---

Published from tag `media-doctor-v0.19.0`.
