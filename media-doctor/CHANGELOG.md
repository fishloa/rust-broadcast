# Changelog

## [Unreleased]

## [0.21.0] - 2027-01-01
### Added

- `dts-hd` track fact (`DtsHdFact`): the DTS Specific box's sampling rate, sample depth, stream construction and whether the XLL lossless extension is present (ETSI TS 102 114 Table E-2) (#5283).
- `TrackFactsCheck` (and `check_mp4_file`) report the header facts a track states as `Info` findings in the text report and `--json`: HDR (HLG, HDR10 static metadata, HDR10+ presence), video profile and level (`H.264 High profile, level 4.0`; H.265 and H.266 with tier), the field order of the picture (`interlaced, top field first`), a time code (`time code 12:23:29:10`), the AC-3 / E-AC-3 dialogue level and the HRD bit rate and buffer size (`stated bit rate 1.6 Mbit/s, buffer 0.1 MB (NAL HRD)`). The JSON report carries the same facts as typed fields beside the findings, in `facts` (`TrackFact`, `TrackFactValue`; names, numbers and units). A track that states none yields no finding (#5283).
- `--warnings-as-errors` on `check`, `check-hls` and `check-dash`: a warning fails the run too. `Report::count(Severity)` and `Report::fails(warnings_as_errors)` count findings a cap folded into a summary as well (#5277).

### Changed

- Dependencies: `metrics` 0.25 and `metrics-exporter-prometheus` 0.19. A host that installs its own `metrics` recorder needs `metrics` 0.25; the exposition golden and every metric name, label and value are unchanged.
- **Scripts see a change:** `media-doctor check`, `check-hls` and `check-dash` now exit 1 when the report holds an error, `--json` included (the report is still printed in full first); they exited 0 whatever they found. A tool failure (unreadable input) still exits 1 with an `error:` line on stderr. `watch` and its exporter are unchanged (#5277).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- A closed output pipe ends the tool quietly with success instead of panicking in `println!` (#5277).
- `check_dash_mpd`: `dash-period-id-duplicate` (Error), two Periods with the same `@id`. It was a `dash-parse-error`, and the rest of the MPD was not checked (#5258).

## [0.20.2] - 2026-12-19
### Changed

- The per-PID `PtsCheck`/`CodecSignallingCheck`/`ParamSetsCheck`/`InterlaceCheck` reassembly and the live `WatchState` pass each TS packet's continuity (`continuity_counter` and adaptation-field `discontinuity_indicator`, ISO/IEC 13818-1 §2.4.3.3) to `mpeg-pes` `PesAssembler`, which now discards the unit a continuity gap caught and closes a bounded PES at its `PES_packet_length` (#5048). Each loss the assembler takes (a continuity gap, a short bounded unit, trailing bytes past a finished unit, or the unit cap) is reported as a `pes-damage` finding (`Severity::Warning`) in the diagnostics, a `media_doctor_pes_damage_total` counter and a per-PID `media_doctor_pes_damaged` gauge in `watch` (new `WatchSnapshot::pes_damage` and `WatchSnapshot::pes_damaged`); a unit dropped on a continuity gap no longer reaches the codec checks.

## [0.20.1] - 2026-12-17
### Changed

- Technically breaking: `check_container_codec` takes a fourth argument, the caller's `&broadcast_bitstream::vp9::Vp9Limits` for the VP9 frame walk, and `ContainerCodecChecker::new` takes the same `&Vp9Limits` (it took nothing); `ContainerCodecChecker` no longer implements `Default`. Pass `Vp9Limits::for_profile(profile)` (#4543).
- Live `WatchState::feed_datagram` drains `TsResync` losses after each chunk, so a long-running watch no longer retains one allocation per sync loss (#4943). The existing resync event and dropped-byte metrics still report the damage.
- HLS multivariant-playlist validation groups renditions by canonical member set and attributes and indexes declared groups once, so checking thousands of equivalent `#EXT-X-MEDIA` groups is linear rather than quadratic (#4940). The reported findings are unchanged.
- `Location` keeps the original bare-integer `pid` field in JSON (`0` for an unknown stream); an HLS media sequence number is carried in the new optional `msn` field, omitted for every other kind of finding. Existing TS and DASH reports are byte-identical to their pre-branch form (#4878).
- HLS cross-reload findings name their media sequence number in the optional JSON `msn` field derived from their `StreamLocator::HlsMediaSequence`, rather than casting it into a packet/line index (#4878).
- `HlsReloadLimits::reload_interval` is an `Option<Duration>`: neither `for_profile` nor `WatchLimits::for_profile` chooses a number, `None` means never reload, `Duration::ZERO` also disables reloads, and `with_reload_interval` sets a positive caller value. Reload metrics stay per-rule counters; finding detail lives in `WatchState::report()` (#4878).
- `payload::decode_ts` takes `packets` as its byte-slice name: the value is a TS packet stream the caller has already bounded, and the wrapped-signature `bounded_input` guard now names that contract (#4560).

### Added

- `HlsReloadState` applies the cross-reload Media Playlist rules of RFC 8216bis §6.2.1/§6.2.2 to successive reloads of one playlist: media/discontinuity sequence monotonicity, segment identity, target-duration stability, start-only removal, ENDLIST stability and EVENT/VOD append-only. `watch --hls-reload <FILE>` observes a local playlist on the caller-supplied reload interval, prints each finding on stderr, records findings in the watch report and publishes per-rule Prometheus counters (#4878).
- `check_hls_playlist` now applies the EXT-X-MEDIA alternate-rendition rules of §4.4.6.1, §4.4.6.1.1 and §4.4.6.2 plus the applicable Apple HLS authoring items, reading the whole tag through the tolerant `broadcast_hls::MasterPlaylist` read and preserving quoted/bare attribute values (#4878).
- `vpcc-bitstream-mismatch`: compare a `vpcC` record with the VP9 bitstream of its track (profile, bit depth, chroma subsampling, full range and frame dimensions) (#4543).
- DVB-DASH profile rules: `check_dash_mpd` applies twenty-four rules of ETSI TS 103 285 V1.4.1 clause 4 (dimensions, segment lists, xlink, video Role main, live and On Demand AdaptationSet and Representation constraints, `@availabilityTimeOffset` and the low-latency ServiceDescription, video attributes, UTCTiming) to an MPD whose `@profiles` names a DVB DASH profile. Each rule is a typed `DvbDashRule` with its clause and severity (#4539).

### Fixed

- Removed the invented `hls-media-instream-id-on-non-cc` rule: RFC 8216bis makes `INSTREAM-ID` OPTIONAL outside CLOSED-CAPTIONS, so only its `[A-Za-z0-9.]` character set is checked. `hls-media-group-members-differ` now compares per-group member sets and corresponding members' non-exempt attributes, treating GROUP-ID and NAME as identities; the RFC's own §9.7 example and differently encoded groups of the same members are clean (#4878).
- A strict Multivariant parse failure with no rule of its own (`BANDWIDTH`, `RESOLUTION`, `FRAME-RATE`, a missing I-frame URI) is still reported as `hls-parse-error` even when the tolerant read emitted unrelated findings (#4878).
- Apple MUST findings for missing LANGUAGE and accessibility requirements are worded as requirements, not suggestions (#4878).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [0.20.0] - 2026-12-08
### Changed

- Technically breaking: `WatchLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `WatchLimits::si` (a `dvb_si::demux::SiDemuxConfig`) and `WatchLimits::conformance` (a `dvb_conformance::Config`) replace `si_gate_capacity` and `conformance_keys`; `with_si_gate_capacity` and `with_conformance_keys` still set them, and `WatchLimits` is no longer `Copy`. `MetricsServerConfig::new` is removed: use `for_profile` and its setters.

## [0.19.1] - 2026-12-05

### Added

- `WatchLimits::for_profile` and `MetricsServerConfig::for_profile` replace the hand-picked watch and metrics numbers; `watch` now uses the `Headend` preset, raising the conformance and SCTE-35 key caps from 1024 to 2048 while keeping the 65 536 SI gate capacity, and the metrics endpoint takes 128 connections, a 10 s deadline and a 100 ms accept pause when the two flags are absent. MP4 reads use the `isobmff` Headend preset instead of unbounded count fields, and the HLS parse bounds are finite (#4560, #4766).
- The `motion-imagery-metadata` feature restores `check --plugin motion-imagery-metadata` and the `st0601` plug-in. It reads each data-track sample through transmux's lazy `Sample::misb()` typed view, so the workspace no longer depends on the third-party `misb` crate directly (#4266).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- `payload::PLUGINS` and `st0601::St0601Decoder` are crate-private, and the duplicated TS-PES test packet helper has one home. Every limit and config preset keeps its typed `with_*` setter (#4795).
- The HLS oracle test fails when `REQUIRE_MSV=1` and `mediastreamvalidator` is absent, so CI's macOS job cannot pass by skipping every case (#4793).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.19.0] - 2026-12-04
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

- VP9 `vpcC` checks take caller-supplied limits and parse every frame of a superframe through the tracked state, so SVC layers are compared once per field (#4543).

- VP9 `vpcC` signalling: chromaSubsampling 0 and 1 both mean 4:2:0, a mismatch is reported when either subsampling bit differs, unknown bitstream range is not compared, and findings are deduplicated per field (#4543).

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

## [0.18.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-dash` 0.2 -> 0.3, `broadcast-hls` 0.8 -> 0.9, `container-probe` 0.5 -> 0.6, `dvb-conformance` 15 -> 16, `dvb-si` 15 -> 16, `dvb-stream` 0.10 -> 0.11, `mpeg-pes` 0.9 -> 0.10, `mpeg-ts` 0.9 -> 0.10, `scte35-splice` 7 -> 8, `timed-metadata` 0.11 -> 0.12, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Fixed
- `PcrCheck` no longer carries the unreachable TR 101 290 indicator 2.3a (`pcr-repetition`) branch: every forward PCR value step over 100 ms without `discontinuity_indicator` is already reported as 2.3b (`pcr-discontinuity`), so 2.3a can never fire in file mode (#3533).

### Tests
- Pin the watch PAT/PMT reconciliation, SCTE-35 cue-timing counters and multi-track reference clock; the CC adaptation-only and third-repeat rules; the PTS stream-id gate and short-unit guard; the sync-byte finding PID; the PTS/DTS/PCR half-range boundary; the `FpsCadenceCheck` cadence comparison and `ParamSetsCheck` HEVC/partial-parameter-set paths against cargo-mutants survivors (audit 23).
- Pin the `check-hls`/`check-dash` subcommands and their `--json` output, an Ambiguous probe tie that includes a TS candidate, the `SO_RCVBUF` shortfall warning, the `avcC`/`hvcC` profile/level/chroma/geometry cross-checks, interlaced AVC, NAL length-prefix framing, the DASH relaxed parse bounds and element positions, duplicate-`@id` severity, timeline/pacing text, HLS master classification, parse-error and finding line numbers, `EXTINF` rounding, part-duration exemptions, and the rendered report counters (audit 23).

## [0.17.0] - 2026-11-17
### Fixed
- `watch --metrics-max-conns` must be at least 1 and `--metrics-io-timeout-ms` must be non-zero; both are rejected at parse time with the flag named, instead of starting a server that refuses every scrape or drops every connection.
- BREAKING: `metrics_server::channel` returns a `watch::Receiver<Bytes>` (was `Receiver<Arc<str>>`), and the exposition is served from that published buffer instead of being copied into a fresh `Vec` on every scrape; `MetricsPublisher` publishes a `Bytes` body accordingly.
- `WatchState`'s PAT/PMT reconciliation indexes each elementary PID's declaring programs (`pid -> program -> stream_type`), so a PAT cycle costs O(programs + PIDs) instead of scanning every program per released PID and every program per PAT entry; a forged fast-cycling PAT can no longer stall ingest quadratically (#2856).

## [0.16.0] - 2026-11-15
### Added
- `Scte35Check` reports a reassembled `splice_info_section` that does not parse (CRC-32 mismatch, impossible length, invalid field) as a `scte35-malformed` Error finding: `SpliceTracker::feed` used to drop such a section silently.

### Dependencies
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: `cli::WatchArgs::udp_config` returns `Result<UdpOptions, broadcast_common::net::InterfaceError>` (was `Result<_, String>`), the error `MulticastInterface::parse` already produces; the binary renders it next to `--udp-interface`. A caller matching on the message text now matches the typed variant (#2695).
- BREAKING: `cli::WatchArgs::metrics_io_timeout` is a `std::time::Duration` (was `metrics_io_timeout_ms: u64`); the `--metrics-io-timeout-ms` flag still takes whole milliseconds and is converted at parse (#2693).
### Changed
- BREAKING: `udp::UdpConfig` and `udp::MulticastInterface` are removed in favour of `broadcast_common::net::UdpOptions`; `udp::bind_udp(SocketAddr, &UdpOptions)` binds through `dvb_stream::udp::bind_udp`, and the new `udp::udp_options(recv_buffer, reuse_addr, interface)` builds the options `--udp-rcvbuf`/`--udp-reuse-addr`/`--udp-interface` describe, with `udp::join_on` for a join's interface. Migration: `UdpConfig { recv_buffer, reuse_addr, interface }` becomes `udp_options(recv_buffer, reuse_addr, interface)`; `recv_buffer: None, reuse_addr: true` becomes `UdpOptions::new().with_reuse_address(true)` (#2663).
- `--udp-interface` now also accepts a system interface name (an IPv4 address, an IPv6 interface index, or a name such as `eth0`); a value written like an IPv4 address but not one is still refused at startup, now with the reason naming what was wrong with it.
- BREAKING: `Location::pid: u32` (one field carrying either a 13-bit TS PID or a 32-bit track id, with `0` for "none") becomes `Location::stream: StreamLocator`, the new `Ts(Pid) | Track(TrackId) | Unknown` enum; `Location::new(packet)` takes no stream id, and `at_pid`/`at_track` keep the typed location. Reports still print the bare number (`pid=0x0100`, `0` when unknown) and JSON still carries the bare integer under the `pid` key, so existing goldens are unchanged (#2650).
### Fixed
- A socket option that cannot apply to the bind address (a multicast group that is not a group, or an interface of the other address family) is refused with `InvalidInput` before a socket exists, instead of reaching the OS as a malformed join (#2663).
- **BREAKING**: `cli` is no longer a default feature. `default = ["std"]`; the
  binary declares `required-features = ["cli"]`, so a plain dependency on the
  library no longer compiles `clap`, `hyper`, `tokio` or the Prometheus
  exporter. Install the binary with `cargo install media-doctor --features cli`
  (previously the bare `cargo install media-doctor`).
- Removed the dead optional `dash-runtime` dependency (never enabled by any
  feature; the DASH validator reads MPDs through `broadcast-dash`).


## [0.15.0] - 2026-11-14
### Changed
- `udp::bind_udp` now uses `dvb_stream::udp::bind_standard` (shared socket bind) instead of its own socket2 sequence (#2472).
- `check_dash_mpd` reads MPDs through the new `broadcast-dash` crate (the `dash` feature now enables `dep:broadcast-dash` instead of `dep:dash-runtime`), so the validator depends on the manifest syntax alone, not on a player (#2355).
- `check_dash_mpd` reads MPDs with `dash_runtime::mpd` (new dependency, under `std`) instead of transmux's MPD model, which was removed (#2340). Its findings are pinned on every MPD fixture and the ISO/IEC 23009-1 examples.

### Added
- `hls-program-date-time-invalid` (Warning): an `#EXT-X-PROGRAM-DATE-TIME` that is not an ISO 8601 date-time (a bare date, say) is reported at its line from the playlist parser's new `MediaPlaylist::diagnostics` instead of failing the playlist (#2591).
- `media_doctor_scte35_cues_total{timing=...}` and the matching `WatchSnapshot` fields: each SCTE-35 cue is judged against the program's reference decode timestamp, by the same engine `compliance-probe` reports.
- Use shared `SpliceTracker` (scte35-splice) and `ConformanceMonitor::indicator_counts()` instead of local copies.
- `check_container_codec` reports `hvcc-array-nal-type` (an `hvcC` array that is not VPS/SPS/PPS/prefix SEI/suffix SEI) and `hvc1-array-completeness` (an `hvc1` entry whose `array_completeness` is not 1 on parameter-set arrays and 0 elsewhere) as warnings, ISO/IEC 14496-15:2017 §8.3.3.1.1 and §8.4.1.1.1 (#1915).

### Fixed
- `has_adts_sync` drops its own syncword pre-test and relies on the strict `transmux::parse_adts_header`, so an AAC-declared PID carrying MP3 frames is now flagged.
- A `MPD@type="list"` MPD (ISO/IEC 23009-1 6th edition) is no longer reported with `dash-period-no-adaptation-sets` for Periods that import an MPD (`ImportedMPD`) or with `dash-static-mpd-missing-duration`; both were false positives.
- No false `dash-static-mpd-missing-duration` when the last `Period` carries `@duration` or the MPD carries `@minimumUpdatePeriod` (ISO/IEC 23009-1 Table 3) (#1925).
- `avcc-sps-mismatch` / `hvcc-sps-mismatch` flag a record level only when it is below the SPS level; a level at or above it is conformant (ISO/IEC 14496-15:2017 §5.3.3.1.1 / §8.3.3.1.1) (#1926).
- `PatPmtVersionCheck` drops a PMT that fails its CRC-32 instead of reporting a spurious `pmt-version` change (#1927).
- Shared codec PSI discovery (`CodecSignallingCheck`, `Scte35Check`, `FpsCadenceCheck`, `ParamSetsCheck`, `InterlaceCheck`) skips PMTs that fail CRC or have `current_next_indicator = 0` and ignores reserved PAT PIDs, through the same gate `PatPmtVersionCheck` uses (#1928).
- The open SCTE-35 event set is capped at 1024 ids, so an out-only feed cannot grow it without limit (#1932).
- A `splice_info_section` byte-identical to the previous one on its PID is a retransmission and no longer raises `scte35-dup-out`; a second out with different content still does (`scte35-other-pid.ts`: 48 warnings before, 0 now) (#1933).
- `CcAnomalyCheck` flags an adaptation-only packet whose CC is not the PID's unincremented previous value (ISO/IEC 13818-1 §2.4.3.3) (#1934).
- An unparseable `#EXT-X-TARGETDURATION` or `#EXTINF` is no longer read as `0`, which flagged every conformant `#EXTINF` as exceeding the target (#1935).
- The ISOBMFF sniff behind the container-codec checks accepts a file that starts with a compressed `!mov` or `!mof` box (ISO/IEC 14496-12:2026 §8.16); the checks themselves need the box inflated and report nothing for it (#1910).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `container-probe` 0.3 -> 0.4, `dvb-conformance` 13 -> 14, `dvb-si` 13 -> 14, `mpeg-pes` 0.7 -> 0.8, `mpeg-ts` 0.7 -> 0.8, `scte35-splice` 5 -> 6, `timed-metadata` 0.9 -> 0.10, `transmux` 0.30 -> 0.31.
- New sibling dependencies: `broadcast-dash` 0.1, `dash-runtime` 0.4, `dvb-stream` 0.9.

## [0.14.0] - 2026-11-07
### Documentation
- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).
### Changed
- BREAKING: `serde` is no longer a default feature; enable `features = ["serde"]` (owner decision 2026-11-07).
- Dropped the unused `thiserror` dependency (c2 TH4).
- TS packet size and sync byte come from `mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE}` instead of a local copy (c6 C6-07).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `container-probe` 0.2 -> 0.3, `dvb-conformance` 12 -> 13, `dvb-si` 12 -> 13, `mpeg-pes` 0.6 -> 0.7, `mpeg-ts` 0.6 -> 0.7, `scte35-splice` 4 -> 5, `timed-metadata` 0.8 -> 0.9, `transmux` 0.29 -> 0.30. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.13.0] - 2026-11-03

### Changed
- Builds against `dvb-si` 12.1, `dvb-conformance` 12.1 and `transmux` 0.29 (were 12.0.1 and 0.28); no functional change in this crate.

## [0.12.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`broadcast-hls` 0.4 -> 0.5, `transmux` 0.27 -> 0.28, `timed-metadata` 0.7 -> 0.8). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.

## [0.11.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-hls` 0.3 -> 0.4, `container-probe` 0.1 -> 0.2, `dvb-conformance` 11 -> 12, `dvb-si` 11 -> 12, `mpeg-pes` 0.5 -> 0.6, `mpeg-ts` 0.5 -> 0.6, `scte35-splice` 3 -> 4, `timed-metadata` 0.6 -> 0.7, `transmux` 0.26 -> 0.27). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).
### Changed
- `CcAnomalyCheck` keeps the previous packet of each PID in a fixed 188-byte array instead of a fresh `Vec` per payload packet: a clean stream is now O(PIDs) allocations, not O(packets) (audit MD-O2, #1112; `tests/cc_anomaly_allocs.rs`).

### Changed

- **BREAKING (#1159):** `Location::at_track(packet, track_id)` takes a `transmux::TrackId` (the report's `pid` field still carries the raw number).

### Changed (BREAKING)

- **BREAKING (#1159):** `WatchSnapshot` `PidFlag::pid` is `mpeg_ts::pid::Pid`. `Location::pid` stays `u32` (it also carries a 32-bit media `track_ID`, so narrowing it to a PID would alias track ids); new `Location::at_pid(packet, Pid)` / `Location::at_track(packet, track_id)` constructors make the kind explicit and all TS diagnostics use `at_pid`.

## [0.10.0] - 2026-10-13
### Changed

- PCR modulus derived from `clock33::WRAP_33BIT`; added `tests/clock33_guard.rs` lexical tripwire.

## [0.9.0] - 2026-10-05
### Added
- `mediastreamvalidator_oracle.rs` (issue #1140): two new cases validate a
  real rendered SSAI Interstitial `EXT-X-DATERANGE`
  (`ssai_runtime::playlist::InterstitialDateRange::to_tag_line`) and a real
  base `EXT-X-DATERANGE` carrying unknown attributes
  (`timed_metadata::daterange::DateRange::extra_attrs`) against Apple's
  independent HLS conformance tool — both validate clean. New dev-dependency:
  `ssai-runtime` (path, default-features = false).
- Features `metrics` (exposition) and `net` (hyper metrics server + socket2 UDP bind; implied by `cli`).
- `WatchSnapshot`, `ConformanceSample`, `PidFlag`, `WatchState::snapshot()`.
- `metrics_server` (`serve`, `channel`, `MetricsServerConfig`, `MetricsPublisher`) and `udp` (`bind_udp`, `UdpConfig`, `MulticastInterface`, `recv_buffer_size`) modules.
- `watch` flags `--udp-rcvbuf`, `--udp-reuse-addr` (default off, as before), `--udp-interface`; IPv6 multicast groups are now joined.
- Dev: `wait-timeout` in the test harness (`tests/support/bounded.rs`); `tests/no_handroll_guard.rs`; the `watch` metrics-server tests no longer reserve-then-rebind ports or sleep.

### Changed (breaking)
- **BREAKING: `check_dash_mpd` now requires the `std` feature.** It parses the
  MPD with `transmux::Mpd`, whose parser is now built on `quick-xml` (hand-rolled
  XML replaced; XML support is `std`-only in `transmux`), so the validator and
  its re-export are gated behind `std`; a `--no-default-features` build keeps
  every other check.
- **Requires `transmux` 0.25.** The `length-prefix-violation`
  fix below uses `transmux::iter_length_prefixed_nals_with`, which is new in
  `transmux` 0.25 — crates.io's `0.24.1` does not carry
  it. The dependency is declared the way this workspace declares every
  in-tree pre-release dependency (a path + caret version, here
  `path = "../transmux", version = "0.25"`), so `check-published-dep-consistency.py`
  is satisfied, but **`media-doctor` cannot be published until `transmux` is
  released with that API** — release prep must order the `transmux` tag first.
  No version is changed here; releases are the orchestrator's job.
- `cli::WatchArgs` gains the public fields `metrics_max_conns: usize`
  (`--metrics-max-conns`) and `metrics_io_timeout_ms: u64`
  (`--metrics-io-timeout-ms`), and the module gains the public constants
  `cli::DEFAULT_METRICS_MAX_CONNS` (32) and
  `cli::DEFAULT_METRICS_IO_TIMEOUT_MS` (5 000). `WatchArgs` is not
  `#[non_exhaustive]`, so a struct literal that names every field no longer
  compiles; construct it via clap (`WatchArgs::parse_from`) instead
  (issue #1112).
- `Location::pid` is now `u32`, not `u16`. The field carries a TS PID for
  transport-stream checks but a media **track id** for container checks, and
  ISO/IEC 14496-12 `track_ID` is a 32-bit field — `check_container_codec`
  narrowed it with `as u16`, silently aliasing every track id above 65535
  onto a lower one. Any code constructing or matching on `Location::pid`
  needs the wider type; `Location::new`'s second parameter is now `u32`
  (issue #1112).
- **BREAKING: `WatchState::render_prometheus` is removed.** The Prometheus text is now produced by `metrics-exporter-prometheus`: use `media_doctor::render_metrics(&WatchState)` (feature `metrics`) or read the typed `WatchState::snapshot()`. Differences in the exposition text for the same input (checked semantically against the golden from `main`, `tests/golden/watch/m6-single.prom`): the `# clauses: ...` comment line is no longer emitted - **loss of operator-visible information, accepted by the orchestrator on 2026-10-03 under the owner's go-ahead** (the clause is only on `ConformanceSample::clause`); a family with no series yet no longer writes bare `# HELP`/`# TYPE` lines (the exporter writes headers only together with a sample); families are separated by a blank line and ordered differently. Example, before: `# clauses: Continuity_count_error=TR 101 290 v1.4.1 Table 5.0a indicator 1.4` after the `media_doctor_conformance_events_total` series, and bare `# HELP media_doctor_pts_dts_anomaly ...` / `# TYPE ... gauge` with no samples; after: both absent. Every HELP text, TYPE and sample value is unchanged.
- The `watch` HTTP response head differs only cosmetically (hyper writes it): header names are lower-case, a `date` header is added, header order differs. Before: `Content-Type: text/plain; version=0.0.4` / `Content-Length: N` / `Connection: close`. After: `content-type: text/plain; version=0.0.4` / `connection: close` / `content-length: N` / `date: Sat, 03 Oct 2026 17:54:15 GMT`.
- `watch` no longer spawns a thread per metrics connection. Over-cap connections are now closed immediately at accept (formerly a hand-written `503`; a 503 per over-cap socket held a task and fd for `io_timeout`); the concurrency cap, the total per-connection deadline and `--metrics-max-conns` / `--metrics-io-timeout-ms` keep their meaning and defaults. A header-read timeout (same value) is now also enforced.
- `watch` renders the exposition at most every 250 ms and flushes when the feed goes quiet, instead of rendering on every scrape.
- The `cli` feature now implies `net` (and so `metrics`).

### Changed

- `Scte35Check` and `media-doctor watch` now share one `SpliceTracker` (section reassembly, `splice_insert` parse, cancel skip, open/closed state machine incl. `auto_return`) instead of two diverged trackers; findings and metrics unchanged (#1141).
- The crate's duplicated logic is consolidated onto single owners (audit
  MD-W10). `check_playlist` (the free function in `playlist.rs`) was a
  near-verbatim second copy of `check_hls_playlist` and had already drifted
  from it (the rule messages differed); it is now a thin alias of
  `check_hls_playlist`, so a rule can only be fixed once, and a test pins the
  two to identical findings. `has_adts_sync` existed as two identical private
  copies (`codec_signalling` and `watch`) and now lives once in
  `diagnostics::codec_common`. `watch`'s decode-timestamp wrap used a second
  hand-rolled `1 << 33` modulus beside the one in `pts_check`; both now use
  `broadcast_common::clock33`.
  **Behaviour change**: `check_playlist` is no longer a reduced-rules check —
  it now runs the same typed Media-Playlist validation as
  `check_hls_playlist`, so it can emit `hls-parse-error`,
  `hls-preload-hint-with-endlist`, `hls-skip-without-can-skip-until` and
  `hls-part-duration-range` findings it previously never produced. Callers
  that counted on the old four-rule subset will see more findings, not fewer
  (issue #1112).
- `media-doctor watch`'s metrics endpoint no longer serves one connection at a
  time on a single accept loop with an untimed blocking read. A TCP client
  that connected and sent nothing (a port scanner, a half-open health check)
  blocked `/metrics` for every later scraper until it gave up — reachable in
  the documented `--metrics-addr 0.0.0.0:9090` deployment, not just locally.
  Each connection is now handled on its own thread, with a
  *total* accept-to-response deadline (`--metrics-io-timeout-ms`, default
  5 000 ms) so a hung or dribbling peer cannot pin a thread for the process's
  lifetime, and at most `--metrics-max-conns` (default 32) connections are
  served at once — a connection beyond the cap is answered `503` and closed
  (issue #1112).
- `media-doctor watch` now rebuilds a program's tracked PIDs when its PMT's
  `version_number` changes, instead of only ever adding to them
  (`entry().or_insert…`). A PMT version bump is how a multiplex signals that
  a program's stream set changed (ETSI EN 300 468 §5.1), so previously a PID
  that moved from AAC to H.264 kept `EsKind::AudioAdts` and reported
  `media_doctor_codec_signalling_mismatch` forever, a removed SCTE-35 PID
  kept being tracked, and a stale decode-timestamp baseline survived a codec
  change (issue #1112).
- The `media-doctor check` CLI no longer misroutes a transport stream whose
  first bytes fail a "`0x47` at byte 0 and byte 188" sniff — a capture that
  does not start on a packet boundary (`tcpdump`/`dd` cuts), a 192-byte M2TS
  or 204-byte RS-framed stream, or a file with a leading junk byte. All of
  those were sent to the container path, which bailed at its ISOBMFF sniff
  and printed **"No issues found."** for a TS full of errors — the worst
  possible answer from a diagnostic tool. Input routing is now
  `container-probe`'s stride×phase lattice search (188/192/204/208 bands),
  and the packet stream is extracted at the matched stride before the TS
  diagnostics run. New dependency: `container-probe` (path + version, behind
  the existing `cli` feature, so the library build is unchanged)
  (issue #1112).
- `check_container_codec`'s `length-prefix-violation` check no longer assumes
  a 4-byte NAL length prefix. The prefix width comes from the track's own
  `avcC`/`hvcC` `lengthSizeMinusOne` (ISO/IEC 14496-15 §5.3.3.1.1 /
  §8.3.3.1.2), where 1-, 2- and 4-byte prefixes are all conformant — a
  conformant MP4 with `lengthSizeMinusOne = 1` previously got a false error
  on every AVC/HEVC sample, and the message no longer claims "4-byte"
  regardless of the record (issue #1112).
- `PtsCheck` and `media-doctor watch` no longer discard the payload of a
  packet carrying a TS-layer `discontinuity_indicator`. Both reset the
  per-PID PES state on such a packet and then `return`ed/`continue`d without
  feeding it — but that packet is normally the `payload_unit_start_indicator`
  start of the first PES after the break, so the first post-break access unit
  was silently dropped and the first post-break timestamp was never
  baselined or checked (the source comment claimed the opposite). Both now
  reset and fall through to feed the packet's payload (issue #1112).
- `PcrCheck` now evaluates TR 101 290 v1.4.1 Table 5.0b indicators 2.3a and
  2.3b exactly as the table defines them, on the difference between two
  consecutive PCR **values**, with no derived arrival clock at all:

  - **2.3b `PCR_discontinuity_indicator_error`** — a difference of two
    consecutive PCR values (PCR_(i+1) - PCR_i) outside 0…100 ms with the
    discontinuity_indicator clear — is an **Error**, and
    now covers a **backward** step as well as a forward one over 100 ms. The
    old code flagged only forward steps over 100 ms, so a PCR that ran
    backwards without signalling it was never reported.
  - **2.3a `PCR_repetition_error`** — more than 100 ms between two consecutive
    PCR values (Table 5.0b note 2: the 40 ms limitation was
    removed in 2005) — is reported at **Info**, once per PID for the worst
    step seen. A recorded file carries no arrival timing, so the PCR value
    step is the only evidence available and cannot support an Error; the
    40 ms tier the module docs used to promise does not exist in the current
    standard and is not implemented. The live `watch` path, which is fed real
    arrival times, is where an Error-severity 2.3a is evaluated.

  A step assigned to 2.3b is **never also reported as 2.3a**: a +600 s
  program splice is one discontinuity, and reporting it as both inflated the
  count and misdescribed it. Measured before this change, the old
  value-derived arrival clock flagged 20 of the 46 committed captures; the
  value-based tiers flag only the six whose real PCR spacing genuinely
  violates the definition, each confirmed by an independent re-parse
  (`media-doctor/tests/tools/max_pcr_step.py`), and the same verdict is
  cross-checked against TSDuck 3.44 for the worst case
  (`fixtures/scte35-ssai/ts/video_with_scte35_splice_insert.ts`: 260 PCRs,
  every step exactly 100 ms, no repetition error in either tool)
  (issue #1112).
- `Scte35Check` and `media-doctor watch` no longer report an auto-return
  break as unbalanced. A `splice_insert` with `out_of_network_indicator = 1`
  and `break_duration.auto_return = 1` is a *self-closing* break — the
  splicer returns after `duration` with no separate "in" cue (ANSI/SCTE 35
  §9.8.2, §9.9.2.2) — which is standard SSAI signalling, but every one of
  them produced a `scte35-unbalanced` finding and kept
  `media_doctor_scte35_open_events` climbing for the life of the process.
  The committed real canonical industry vector (`fixtures/ts/scte35-real.ts`,
  event_id `0x4800008f`) is exactly such a break; the fixture test that
  asserted the opposite held a wrong premise and now asserts the vector
  parses and is correctly *not* flagged. `watch` also no longer retains
  closed events: its per-PID map now holds one entry per *currently open*
  break instead of one per `splice_event_id` ever seen, so a long-running
  ingest cannot grow it without bound (issue #1112).
- `check_hls_playlist`'s `hls-part-duration-range` rule no longer misapplies
  RFC 8216bis §4.4.4.9. The INDEPENDENT/GAP/followed-by-GAP/final-part
  exemptions relax only the "at least 85% of the Part Target Duration"
  floor — "MUST be less than or equal to the Part Target Duration" applies
  to *every* part, so an INDEPENDENT or final part overrunning PART-TARGET
  (the common real fault, a keyframe-aligned part overrunning its target) is
  now flagged instead of silently accepted. The open (in-progress) segment's
  parts — the live edge, and the parts a client is about to fetch — are now
  checked too; previously only *closed* segments were. The rule table's
  documented severity (Warning) also disagreed with the emitted severity
  (Error); the table now says Error, and each finding names the bound it
  violated (issue #1112).
- `PatPmtVersionCheck` no longer hand-rolls its PAT/PMT walk. The old
  4-byte-stride loop over the section body read the trailing CRC_32 as a
  fourth program entry (so a PAT's own CRC bytes were registered as a PMT
  PID — on the committed `m6-single.ts` fixture that aliased PID `0x03EF`,
  and a PMT there would report a `pmt-version` finding for a table the PAT
  never declared), registered `program_number 0` (the NIT PID) as a PMT PID,
  never validated the section CRC (a corrupted section raised a spurious
  version change), compared `current_next_indicator = 0` next-generation
  sections against the current one (flip-flopping findings on a mux that
  pre-announces a version), and keyed version state on `(pid, table_id)`
  with no `table_id_extension` — so two PMTs legally sharing one PID
  (ISO/IEC 13818-1 §2.4.4.8) emitted a finding on every repetition. It now
  parses with `dvb-si`'s typed `PatSection`/`PmtSection`, validates the
  CRC-32 via `mpeg_ts::section::Section::validate_crc`, skips
  next-generation sections, keys on `(pid, table_id, table_id_extension)`,
  and attributes each finding to the TS packet index it was seen at rather
  than packet 0. Cross-checked against TSDuck 3.44's independent PAT/PMT
  analysis of `m6-single.ts` (issue #1112).
- `media-doctor/tests/integration.rs`'s PAT/PMT fixture builders computed the
  CRC-32 over the wrong byte range (skipping the 3-byte section header, which
  ISO/IEC 13818-1 Annex B includes) through a second, private CRC
  implementation; `pat_pmt_version_no_changes` used a zeroed placeholder CRC,
  so it never exercised a real section. Both now use
  `broadcast_common::crc32_mpeg2::compute` over the whole section
  (issue #1112).

### Fixed
- `watch` metrics server: the over-cap `503` is now reliably delivered on Linux.
  The refusal path discards any bytes the peer already sent before closing (an
  unread receive buffer makes Linux close with RST, which can destroy the 503
  in flight). `tests/watch_metrics_server.rs` no longer relies on a fixed
  `sleep` for the accept loop to take its slots: it proves the cap is full
  (a probe is refused and every held connection is still open). The old tests
  failed deterministically on Linux because the startup readiness probe still
  held a slot, so a held connection was refused and the over-cap one was
  accepted instead.
- `Scte35Check` no longer only inspects the conventional PID `0x01F0` for
  SCTE-35 `splice_info_section`s — it now discovers the real cue PID(s) from
  the PMT (`stream_type 0x86`), as `watch.rs` already did, falling back to
  `0x01F0` only when the stream carries no PSI at all. Any real capture whose
  cue PID isn't `0x01F0` previously got zero SCTE-35 findings. Verified
  against a real TSDuck-built fixture whose cue is on PID `0x0150` (issue
  #1046).
- `codec_common::collect_pmt_streams` now dedups by elementary PID (latest
  PMT generation wins) instead of recording one entry per PMT repetition —
  a PMT repeats roughly every 100 ms, so the previous list, and every
  `.contains()` scan over it in `codec_signalling`/`param_sets`/`interlace`,
  grew (and were scanned) once per repetition rather than once per declared
  PID, quadratic in stream length (issue #1069).
- `check_dash_mpd` now checks `Representation@id` uniqueness over the whole
  **Period** rather than each AdaptationSet separately, as ISO/IEC 23009-1
  §5.3.5.2 Table 7 requires ("shall be unique within a Period"). The
  realistic violation — the same `@id` reused by two AdaptationSets of one
  Period — was invisible to the per-AdaptationSet check. The same function's
  `SegmentTimeline` walk also treated a negative `@r` as a single repeat with
  a "not valid per spec" comment; `@r = -1` is legal and means "repeat until
  the next `S` element or the end of the Period" (§5.3.9.6.2 Table 17), so
  the following `S` element's explicit `@t` now governs instead of a guessed
  end time (issue #1112).
- `check_hls_playlist`/`check_playlist` no longer discard the structured
  parse error and no longer confuse Media and Multivariant Playlists. The
  playlist kind is now classified from the tags it carries
  (`#EXT-X-STREAM-INF`/`#EXT-X-I-FRAME-STREAM-INF` for Multivariant,
  `#EXTINF`/`#EXT-X-TARGETDURATION` for Media, RFC 8216bis
  §4.4.3.1/§4.4.4.1/§4.4.6.1) instead of by which parse happened to succeed —
  a *Media* Playlist that failed its media parse (no segments, no
  TARGETDURATION) used to fall into the multivariant branch, whose rule set
  was empty, and was reported clean. A parse failure now reports the
  parser's own message, which carries the offending line number, the line
  verbatim and the reason, replacing a bare "failed to parse" with no
  location (issue #1112).

## [0.8.0] - 2026-08-11

### Fixed
- **`cc-anomaly` (`CcAnomalyCheck`) under-enforced ITU-T H.222.0 /
  ISO/IEC 13818-1 §2.4.3.3's "legal duplicate" rule in two ways**, both now
  delegated to the new shared `broadcast_common::ts_dup`
  (`check_duplicate`) — the same primitive `dvb-conformance` was fixed to
  use for issue #956:
  - **Byte-identity was payload-only.** The check compared only the
    elementary-stream payload slice between a same-CC pair, so a packet
    whose adaptation-field content changed (e.g. `splice_countdown` or
    OPCR) while the payload stayed identical was wrongly accepted as a
    legal duplicate. Under §2.4.3.3 a duplicate repeats the original byte
    for byte, with only the PCR fields re-encoded to a valid value, so only
    the PCR field is exempt from byte-for-byte identity.
  - **The one-repeat-only rule was never enforced.** An unbounded run of
    byte-identical (PCR excepted) repeats on the same CC was silently
    accepted forever; the spec permits exactly one repeat, and a third
    consecutive one is itself flagged.
  - **Behaviour change**: on the committed `m6-duplicate.ts` fixture, the
    strict byte-identity rule and third-repeat rule do not change the
    finding count (879, unchanged from `m6-single.ts` — this fixture's
    duplicate packets are all genuinely legal under the strict rule and
    contain no third-repeat runs, confirmed by an independent oracle added
    to `tests/integration.rs` that recomputes legal/illegal-repeat counts
    directly via `broadcast_common::ts_dup`), so the two fixture tests'
    bounds tightened to exact counts but did not move. A stream that DOES
    carry an AF-body-only difference or a third consecutive repeat will
    now report additional `cc-anomaly` findings that this check previously
    missed — confirmed with synthetic packets exercising both gaps.
  - Also corrects a stale doc-comment on the fixture test
    (`cc_anomaly_m6_duplicate_legal_dups_not_flagged`), which claimed
    `m6-duplicate.ts` has "4 true legal duplicates"; the correct count
    under the spec's byte-identity rule is 5 (matching `ts-fix`'s existing,
    correct count on the same fixture).
- `pts_check`'s wrap-aware backward-jump delta now delegates to
  `broadcast_common::clock33::wrapping_forward_distance` — the shared owner
  of this math (a duplication-audit consolidation with `timed-metadata`,
  `transmux`, `compliance-probe`, each of which previously hand-rolled the
  same modular-distance formula). Identical computation, no behaviour
  change; no public API change (internal only).
- **Version bumped 0.7.0 -> 0.8.0 for epoch purity.** In-tree `media-doctor`
  0.7.0 requires `transmux ^0.23`, but the *published* 0.7.0 requires
  `^0.22`; the caret epoch had moved without a version bump. A published
  bucket spanning two epochs breaks consumers of both lines (#858), so the
  version moves instead. Caught by
  `tools/check-published-dep-consistency.py` when `compliance-probe` became
  the first in-tree consumer.
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
All notable changes to `media-doctor` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.7.0] - 2026-08-02

### Changed
- `hls-part-duration-range` severity raised from Warning to Error
  (RFC 8216bis §4.4.4.9 MUST: the 85% partial-segment duration floor is a
  MUST, not a SHOULD). Validator exceptions for INDEPENDENT=YES, GAP=YES,
  immediately-before-GAP, and final-part-of-segment are unchanged.

### Added
- `mediastreamvalidator_oracle.rs` test harness (issue #870): renders every
  HLS playlist shape the origin can produce and validates each with Apple's
  own `mediastreamvalidator` — a genuinely independent oracle, unlike
  validating our renderer against our own `check_hls_playlist` (both encode
  the same reading of the spec, so a shared misreading passes both). macOS-
  only; skips loudly (prints why) when the binary isn't on `PATH`, so it is
  a no-op on Linux/CI. Calibrated against the RFC's own §9 example
  playlists first (`fixtures/hls/spec/`) and proven to bite against a
  deliberately malformed playlist. Caught and fixed a real gap in
  `transmux`'s CMAF-HLS `HlsPackager`: no `#EXT-X-MAP` tag was emitted at
  all (see `transmux`'s own CHANGELOG). Wired into the `golden-gate` CI job
  (non-blocking, same posture as the existing `ffprobe` check) and
  documented as a local command in `CLAUDE.md`.

### Changed
- `check_hls_playlist`'s structured parse layer now uses `broadcast-hls`
  directly instead of reaching through `transmux` for it (issue #878) — this
  crate no longer needs `transmux` solely to parse an M3U8 playlist (it
  still depends on `transmux` for container/codec diagnostics). No public
  API or behaviour change: `check_hls_playlist`/`check_playlist` still take
  `&str` and never exposed the playlist types themselves.

## [0.6.1] - 2026-07-30

### Fixed
- Floor `mpeg-ts` to `0.3.1`. The `^0.3` bucket also contains 0.3.0, which is
  built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).
- Floor `timed-metadata` to `0.4.1`. The `^0.4` bucket also contains 0.4.0,
  which is built against `broadcast-common` 8, creating the same split-bucket
  risk (#858).

## [0.6.0] - 2026-07-30

### Changed (Breaking)
- `cli::Cli` now carries `#[non_exhaustive]` (issue #806's non_exhaustive
  drift-guard audit). Not expected to affect real consumers (this is the
  binary's own top-level subcommand enum), but is technically a public API
  change since `cli` is a public module.

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).
- HLS manifest validator `check_hls_playlist()` (issue #756) — structured
  validation via `transmux::MediaPlaylist::parse`, plus LL-HLS rules:
  `hls-preload-hint-with-endlist` (RFC 8216bis §4.4.5.3),
  `hls-skip-without-can-skip-until` (§4.4.3.8),
  `hls-part-duration-range` (§4.4.4.9), `hls-malformed-daterange` (§4.4.5.1),
  `hls-parse-error` (§4).
  - 12 manifest rules are spec-mandated but **deferred** with stated reasons
    (see [`README.md §Deferred Manifest Rules`](README.md#deferred-manifest-rules)).
    The list was previously recorded only in the PR body and is now permanently
    documented there. `hls-version-tag-after-segments` is explicitly recorded
    as **not a spec requirement** — RFC 8216 imposes no position constraint on
    `#EXT-X-VERSION` (unlike MEDIA-SEQUENCE and DISCONTINUITY-SEQUENCE, which
    explicitly require position-before-first-segment).
- DASH MPD validator `check_dash_mpd()` (issue #756) — structured validation
  via `transmux::Mpd::parse`: `dash-static-mpd-missing-duration` (ISO/IEC
  23009-1:2012 §5.3.1.2 Table 3, CM), `dash-representation-id-duplicate`
  (§5.3.5.2 Table 7), `dash-segment-timeline-monotonic` (§5.3.9.6.2),
  `dash-period-no-adaptation-sets` (§5.3.2), `dash-parse-error`.
  - Deleted `dash-bandwidth-mismatch` before release: it was a heuristic
    not grounded in any ISO/IEC 23009-1 clause and produced false positives
    on standard ABR ladders (reviewer-confirmed against
    `dash.akamaized.net/akamai/bbb_30fps/bbb_30fps.mpd`).
- CLI subcommands `check-hls` and `check-dash` (issue #756).

## [0.5.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

### Changed (originally drafted as 0.4.3, never separately published — crates.io jumps 0.4.2 → 0.5.0)
- Widen the `transmux` dependency to `0.20` (was `0.18`), picking up
  transmux's media-plane IR changes: `Sample.data` is now `bytes::Bytes`
  and the IR types moved into a `transmux::ir` module. media-doctor's own
  public API is unchanged (no transmux type crosses its boundary), so this
  remains a patch release.

## [0.4.2] - 2026-07-21
### Changed
- Widen the `transmux` dependency to `0.18` (was `0.17`) and the internal
  `mpeg-ts` dependency to `0.3` (was `0.2`; issue #663) — dependency-floor
  bumps only, no functional change to `media-doctor`. Internal test helpers
  updated to `mpeg_ts::mux::SectionPacketiser`/`packetise` (the `mpeg-ts` 0.3
  British-spelling rename).

## [0.4.1] - 2026-07-14
### Changed
- Widen the `transmux` dependency to `0.16` (was `0.15`): transmux 0.16.0 adds
  the CENC/CBCS encrypt path (issue #564) and makes one breaking struct-literal
  change (`dash::ContentProtectionSystem` gained a `pssh` field). media-doctor's
  own code is unchanged; this is a dependency-floor bump only.

## [0.4.0] - 2026-07-12
### Added
- `media-doctor watch` — a live, continuous compliance probe (issue #665,
  `docs/history/IDEAS-2026-07.md` item #4): ingests a raw MPEG-TS feed over **UDP**
  (`--udp <host:port>`, unicast or multicast — auto-joins the IPv4 multicast
  group when the address is in range) and serves an accumulated snapshot as
  Prometheus text exposition format on `GET /metrics` (`--metrics-addr`,
  default `127.0.0.1:9090`).
  - **Scope note**: this release is UDP-only. The full product-vision idea
    also covers SRT; SRT ingest needs `srt-runtime`'s sans-IO handshake/ARQ
    engine and is left as a follow-up issue, not implemented here.
  - New dependency on `dvb-conformance`: every TS packet is fed to
    `ConformanceMonitor`, exposing the full ETSI TR 101 290 indicator set
    (`media_doctor_conformance_events_total{indicator=...,priority=...}`,
    `media_doctor_conformance_in_sync`), timed against wall-clock arrival
    time rather than stream-embedded PCR.
  - PMT-declared SCTE-35/H.264/HEVC/AAC-ADTS PIDs are discovered dynamically
    (via `dvb-si`'s `SiDemux`, not a fixed PID), feeding incremental
    SCTE-35 `splice_insert` open/closed tracking
    (`media_doctor_scte35_events_total`, `media_doctor_scte35_open_events`),
    decode-timestamp (DTS, else PTS) backward-jump detection
    (`media_doctor_pts_dts_anomalies_total`,
    `media_doctor_pts_dts_anomaly{pid=...}`), and declared-codec-vs-bitstream
    framing mismatch (`media_doctor_codec_signalling_mismatch{pid=...}`) —
    the same checks as `Scte35Check`/`PtsCheck`/`CodecSignallingCheck`,
    restructured to hold state across packets instead of scanning a whole
    buffer. `PcrCheck`/`CcAnomalyCheck` are intentionally not re-wired
    separately: `ConformanceMonitor` already computes the equivalent
    PCR-repetition/discontinuity and continuity-count indicators from the
    same per-packet data.
  - The ingest/metrics core (`media_doctor::WatchState`) is plain
    `no_std`+`alloc` logic with no socket dependency — `feed_datagram` takes
    a raw byte slice and `render_prometheus` renders the current snapshot,
    both unit-tested directly against a real capture
    (`fixtures/ts/m6-single.ts`) chunked into UDP-payload-sized pieces, with
    no socket opened. The `cli`-gated binary is a thin `UdpSocket`/
    `TcpListener` shell (two `std::thread`s sharing `Arc<Mutex<WatchState>>`
    — no async runtime) around this core.
  - Datagrams need not be 188-byte-aligned: `mpeg_ts::resync::TsResync`
    recovers sync-byte-aligned TS packets from whatever bytes are actually
    present, buffering partial packets across calls.
  - Prometheus exposition is hand-rolled (`# HELP`/`# TYPE` + label lines) —
    no `prometheus` crate dependency, matching this workspace's
    dependency-light CLI ethos; the format is simple enough that a small
    formatter is less code than a crate integration.

## [0.3.0] - 2026-07-04
### Added
- Codec-level signalling-vs-bitstream cross-validation checks (issue #567), reusing
  `transmux`'s SPS/NAL/ADTS decoders — no duplicated parsing:
  - `CodecSignallingCheck`: flags a PMT-declared H.264/HEVC/AAC-ADTS PID
    (`stream_type` `0x1B`/`0x24`/`0x0F`) whose elementary stream never once looks
    like that codec's framing (no Annex B NAL / no ADTS sync anywhere) —
    `codec-signalling-mismatch`.
  - `FpsCadenceCheck`: flags an AVC/HEVC track whose VUI-declared frame rate
    disagrees (>10%) with the measured PES-timestamp sample cadence —
    `fps-cadence-mismatch`.
  - `ParamSetsCheck`: flags an IDR (AVC) / IRAP (HEVC) access unit that appears
    on the wire before its PID's SPS+PPS have been observed —
    `missing-parameter-sets`.
  - `InterlaceCheck`: surfaces AVC `frame_mbs_only_flag == 0` (interlaced coding
    tools) — `avc-interlaced-content` (Info; TS/PMT signalling carries no
    progressive/interlace container claim to compare against).
  - `check_container_codec` — a new ISOBMFF/CMAF codec-level check (fragmented via
    `Fmp4Demux`, progressive via `ProgressiveDemux`) for MP4/CMAF input: `avcC`/
    `hvcC` profile/level/chroma vs the record's own embedded SPS
    (`avcc-sps-mismatch`/`hvcc-sps-mismatch`), sample-entry `width`/`height` vs the
    SPS-decoded coded dimensions (`container-sps-dimension-mismatch`), AVC
    `frame_mbs_only_flag == 0` (`avc-interlaced-content`, mirroring `InterlaceCheck`),
    and an Annex B start code left in place of a sample's 4-byte NAL length prefix
    on an AVC/HEVC track (`length-prefix-violation`).
  - The CLI `check` command now sniffs its input (`0x47` TS sync at packet 0/1)
    and runs the TS diagnostic set (v1 + the new codec checks above) for a TS
    file, or `check_container_codec` for an ISOBMFF/CMAF file — one command,
    no new flag.
- Dependency on `transmux` (path, `default-features = false`) for the SPS/NAL/ADTS
  decoders and the `Media`/`Fmp4Demux`/`ProgressiveDemux`/`TsDemux` IR reused by
  the checks above.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.0] — 2026-07-01
### Added
- `check_playlist` — text-input HLS playlist validator (RFC 8216): flags a missing
  `#EXTM3U` header, a media playlist without `#EXT-X-TARGETDURATION`, an `#EXTINF`
  duration exceeding the target, and a malformed `#EXT-X-DATERANGE` line (validated
  via `timed-metadata`). Adds `timed-metadata` dependency.
- `Scte35Check` diagnostic: container-level SCTE-35 splice consistency —
  reassembles `splice_info_section`s (table_id 0xFC) and flags unbalanced
  `splice_insert` out/in pairs (out with no matching in by stream end) and
  duplicate open "out"s per `splice_event_id`. Adds `scte35-splice` dependency.
- `PtsCheck` diagnostic: per-PID PES PTS/DTS monotonicity (33-bit wrap-unrolled,
  so a legal wrap is not flagged) + forbidden `PTS_DTS_flags == 0b01` detection
  (ITU-T H.222.0 §2.4.3.7). Honours signalled TS-layer discontinuities.
- Dependency on `mpeg-pes` for PES reassembly + PTS/DTS extraction.

### Fixed
- `PtsCheck` no longer false-positives on real streams. It now (a) only examines
  real PES PIDs (payload starts `00 00 01` + a PES stream_id), so PSI/SI PIDs
  like EIT (0x0012) are no longer misread as PES headers, and (b) validates the
  **decode timestamp** (DTS when present, else PTS) rather than PTS — legal
  B-frame PTS reordering is no longer flagged as `pts-backward`. Verified against
  real captures (`h264_aac.ts`, `france-tnt-pcr.ts`) which now yield zero findings.
- The CLI now runs the full diagnostic set (`SyncByteCheck`, `PatPmtVersionCheck`,
  `CcAnomalyCheck`, `PcrCheck`, `PtsCheck`, `Scte35Check`) — previously only
  `SyncByteCheck` ran.

_Unreleased — `media-doctor` has not yet been published to crates.io._
