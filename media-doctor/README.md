# media-doctor

[![crates.io](https://img.shields.io/crates/v/media-doctor.svg)](https://crates.io/crates/media-doctor)
[![docs.rs](https://img.shields.io/docsrs/media-doctor)](https://docs.rs/media-doctor)

**A lint-style diagnostics harness for MPEG-2 Transport Streams, fMP4/CMAF codec signalling, HLS playlists and DASH MPDs, with a CLI and a live UDP `watch` mode that serves Prometheus metrics.**

The [crate-root guide](https://docs.rs/media-doctor) has the library quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags; this README also documents the CLI.

## What it does / what it does not

Each `Diagnostic` checks one rule against a transport stream one packet at a
time through `DiagnosticRunner` and pushes `Finding`s (severity, location,
machine-readable `rule_id`, message) into a `Report`. A caller already holding
a whole buffer can use `Diagnostic::run` / `run_all`, gated behind the
non-default `test-support` feature. A CLI runs the set over a file (`check`), validates a playlist
(`check-hls`) or manifest (`check-dash`), or ingests a live UDP feed and exposes
what it sees as Prometheus text (`watch`). It is for QC of captures and
packager output, CI gates (`--json`), and live health probes. Diagnostics are
validated against real captures (a clean H.264+AAC stream and a multi-programme
DVB capture give zero false positives) plus crafted fault fixtures, and the HLS
output of the workspace's packagers is cross-checked against Apple's own
`mediastreamvalidator` (macOS-only oracle test).

It does not repair streams (see `ts-fix`), grade DVB conformance by TR 101 290
indicator (see `dvb-conformance` / `compliance-probe`), decode elementary
streams, or fetch anything over the network: the HLS and DASH validators judge
only what is in the manifest text. Rules that need fetched segments are listed explicitly under "Deferred manifest rules";
cross-reload playlist rules are in [`HlsReloadState`].

## Standards supported

CMAF checks: `ContainerCodecChecker` reads CMAF tracks as ISOBMFF (and, under `test-support`, the `check_container_codec` convenience); the segment-level CMAF rules live in `transmux::validate` (accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg; constraints from DASH-IF IOP v4.3 and CTA-5001-E, no ISO/IEC 23000-19 clause claimed).

Editions are the ones cited in the module docs; the ISO/IEC 23009-1:2026
transcriptions live under `private/specs-verified/dash/23009-1/` (the standard
itself is not vendored, so the edition is marked unverified); ISO/IEC
14496-12:2026 and 14496-15:2017 are in the private repo and verified.

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 | H.222.0 v9 (08/2023) (vendored; verified) | §2.4.3.2 sync byte; §2.4.3.3 continuity_counter and legal duplicates (`mpeg_ts::ts_dup`); §2.4.3.5 PCR; §2.4.3.7 PTS/DTS and the forbidden `PTS_DTS_flags == 01`; §2.4.4 PAT/PMT versioning; Table 2-34 stream_type | Full for the listed checks | `SyncByteCheck`, `CcAnomalyCheck`, `PcrCheck`, `PtsCheck`, `PatPmtVersionCheck`. |
| ETSI TR 101 290 | V1.4.1 (vendored; verified) | PCR discontinuity (2.3b) from the PCR value stream; full indicator set in `watch` via `dvb-conformance` | Partial | 2.3a is not emitted in file mode (every forward step over 100 ms without the indicator is already 2.3b); 2.4 `PCR_accuracy_error` is not computable (see `dvb-conformance`). |
| ANSI/SCTE 35 | 2023r1 (vendored; verified) | `splice_insert` out/in pairing, duplicate open "out"s (`Scte35Check`) | Partial: `splice_insert` | |
| ITU-T H.264 / H.265 | vendored (editions per `private/specs-md/INDEX.md`) | §7.4 / §E.2.1 SPS decode via `transmux`: stream_type vs actual codec, VUI frame rate, parameter sets before IDR/IRAP, interlace (`frame_mbs_only_flag`) | Partial: the fields named | Codec bitstreams are never decoded beyond headers. |
| ISO/IEC 14496-12:2026 / 14496-15:2017 | 14496-12:2026 (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`); 14496-15:2017 (vendored; §4.3.2-4.3.3, 5.3.3, 5.4.1-5.4.3, 8.3.3, 8.4.1-8.4.3 transcribed from the page images under `private/specs-verified/mpeg/isobmff/`) | `avcC`/`hvcC` profile/level/chroma/bit-depth vs in-band SPS; sample-entry dims vs SPS dims; no Annex B start codes in samples (`check_container_codec`) | Partial | |
| RFC 8216bis (HLS) | draft-pantos-hls-rfc8216bis-22 (vendored: `private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`, 1 May 2026) | Structured parse via `broadcast_hls::MediaPlaylist` plus 8 media rules, and a tolerant `broadcast_hls::MasterPlaylist` read with media-doctor-owned alternate-rendition rules (§4.4.6.1, §4.4.6.1.1, §4.4.6.2, §4.4.6.3) | Partial | See below and "Deferred manifest rules". |
| ISO/IEC 23009-1 (DASH MPD) | ISO/IEC 23009-1:2026 (transcribed under `private/specs-verified/dash/23009-1/`; the standard itself is not vendored, edition unverified) | Structured parse via `broadcast_dash::Mpd` plus 6 rules | Partial | The ISO/IEC 23009-1 §8 interoperability points are not vendored, so no rule is written for them. |
| ETSI TS 103 285 (DVB-DASH) | V1.4.1 (vendored: `private/specs/etsi_ts_103_285_v01.04.01_dvb_mpeg_dash_profile.pdf`) | 24 clause 4 rules (`DvbDashRule`) on an MPD whose `@profiles` names `urn:dvb:dash:profile:dvb-dash:2014` or `2017` | Partial | Clauses 4.1, 4.2.2, 4.2.4, 4.2.5, 4.2.7, 4.2.8, 4.2.9, 4.4, 4.5 and 4.7.2; the rest is under "Deferred manifest rules". |

## Feature flags

| Feature | Default | What it enables |
|---|---|---|
| `std` | yes | `std::error::Error` impls, `std` traits, and (through `dash`) the MPD validator |
| `dash` | yes (via `std`) | The DASH MPD validator `check_dash_mpd`; enabling `std` turns this on |
| `serde` | no | JSON report output (`serde`, `serde_json`) |
| `metrics` | no | `render_metrics` / `publish_metrics`: the `metrics` facade and `metrics-exporter-prometheus` (implies `std`) |
| `net` | no | `metrics_server` (`hyper` http1 `GET /metrics`) and `udp` (`socket2` bind); implies `metrics` |
| `cli` | no | The `media-doctor` binary (`clap`), including `watch`; implies `std`, `net` and `serde`, and pulls in `container-probe` |
| `test-support` | no | Whole-buffer conveniences `run_all`, `Diagnostic::run`, `PmtStreamIndex::from_ts` and `check_container_codec`; not for production use |

`serde` and `cli` are opt-in and off by default; enable them explicitly. A
library dependency therefore costs no `clap`/`hyper`/`tokio` unless asked for:

```toml
media-doctor = { version = "0.20", features = ["serde"] }
```

Without `std` the library is `no_std` + `alloc`.

```toml
[dependencies]
media-doctor = { version = "0.20", default-features = false } # library only
```

## Library quick start

```rust
use media_doctor::{
    check_hls_playlist, Diagnostic, DiagnosticRunner, PmtStreamIndex, PtsCheck, Report,
    SyncByteCheck,
};
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::ResyncConfig;
use std::fs::File;
use std::num::NonZeroUsize;

// A real capture, fed one packet at a time from 1 MiB reads; never held whole.
let file = File::open("../fixtures/ts/h264-aac.ts").unwrap();
let read_chunk = NonZeroUsize::new(1 << 20).unwrap();
let checks: [&dyn Diagnostic; 2] = [&SyncByteCheck, &PtsCheck];
let mut runner = DiagnosticRunner::new(&checks, &PmtStreamIndex::empty(), 10_000);
for packet in PacketReader::new(file, read_chunk, ResyncConfig::standard()) {
    runner.feed(&packet.unwrap());
}
let mut report = Report::with_cap(10_000);
runner.finish(&mut report);
assert!(report.findings().is_empty(), "a clean stream has no findings");

// HLS: EXTINF longer than TARGETDURATION is an error (RFC 8216bis §4.4.3.1).
let mut report = Report::with_cap(10_000);
check_hls_playlist(
    "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:15.0,\nseg0.ts\n#EXT-X-ENDLIST\n",
    &mut report,
    &broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_playlist_bytes(1 << 20)
        .with_max_segments(10_000)
        .with_max_segment_bytes(1 << 30),
);
for f in report.findings() {
    println!("[{}] {} @ {:?}: {}", f.severity.name(), f.rule_id, f.location, f.message);
}
assert!(report.findings().iter().any(|f| f.rule_id == "hls-extinf-exceeds-target"));
```

`run_all(ts, &[&dyn Diagnostic], &mut report)` runs several diagnostics in order
over a buffer; `DiagnosticRunner` drives them together over a packet stream
(`PmtStreamCollector` supplies the PMT-declared set), which is what `check`
does for a capture on disk.
`check_dash_mpd(text, &mut report, &limits)` validates an MPD (needs `std`); both validators
read under the parse bounds the caller passes.

## Diagnostics

| Check | Detects |
|---|---|
| `SyncByteCheck` | missing `0x47` sync bytes |
| `PatPmtVersionCheck` | PAT/PMT `version_number` changes across the stream |
| `CcAnomalyCheck` | continuity-counter discontinuities (honouring legal duplicates and `discontinuity_indicator`) |
| `PcrCheck` | PCR jitter / discontinuity on the PCR PID, honouring signalled discontinuities |
| `PtsCheck` | non-monotonic **decode** timestamps (DTS, else PTS: legal B-frame PTS reorder is not flagged) and forbidden `PTS_DTS_flags == 0b01`, on real PES PIDs only |
| `Scte35Check` | unbalanced `splice_insert` out/in pairs, duplicate open "out"s |
| `CodecSignallingCheck` | PMT `stream_type` vs actual ES codec; `esds` ASC vs ADTS (reuses `transmux` SPS decoders) |
| `FpsCadenceCheck` | VUI frame rate vs track timescale cadence |
| `ParamSetsCheck` | missing SPS/PPS/VPS before the first IDR/IRAP |
| `InterlaceCheck` | interlaced coding (`frame_mbs_only_flag == 0`) reported as a content fact |
| `TrackFactsCheck` | the header facts a track states as `Info` findings: HDR (HLG, HDR10, HDR10+), video profile and level, field order, time code, AC-3/E-AC-3 dialogue level, HRD bit rate and buffer size; `check_mp4_file` emits the same for MP4 tracks |
| `ContainerCodecChecker` | `avcC`/`hvcC` vs in-band SPS; sample-entry dims vs SPS dims (ISOBMFF/CMAF); `vpcc-bitstream-mismatch`: a `vpcC` record vs its track's VP9 bitstream (profile, bit depth, chroma subsampling, full range, frame size), walked under the caller's `Vp9Limits` |
| `check_mp4_file` | the same ISOBMFF checks, streamed from an open file through `Mp4Demux` in bounded memory |
| `check_hls_playlist` | HLS validator: `hls-missing-extm3u`, `hls-missing-targetduration`, `hls-extinf-exceeds-target`, `hls-malformed-daterange` (§4.4.5.1), `hls-program-date-time-invalid` (RFC 8216 §4.3.2.6), `hls-preload-hint-with-endlist` (§4.4.5.3), `hls-skip-without-can-skip-until` (§4.4.3.8), `hls-part-duration-range` (§4.4.4.9), the `hls-media-*` alternate-rendition rules (§4.4.6.1, §4.4.6.1.1, §4.4.6.2 and Apple authoring items 4.4–4.7, 5.11, 8.10), `hls-parse-error` (§4) |
| `HlsReloadState::observe` | Cross-reload Media Playlist rules (see the HLS cross-reload table below), including EXT-X-SKIP delta updates and caller-supplied tracking/finding/interval bounds. `watch --hls-reload <FILE> [--hls-reload-interval-ms N]` re-reads on the watch clock, including when no datagrams arrive (§6.2.1, §6.2.2) |
| `check_dash_mpd` | DASH validator: `dash-static-mpd-missing-duration` (§5.3.1.2), `dash-dynamic-mpd-no-availability-start`, `dash-representation-id-duplicate` (§5.3.5.2 Table 10), `dash-period-id-duplicate` (§5.3.2 Table 4), `dash-segment-timeline-monotonic` (§5.3.9.6.2), `dash-period-no-adaptation-sets` (§5.3.2), `dash-parse-error`; on a DVB-DASH MPD also the `dvb-dash-*` rules of ETSI TS 103 285 clause 4 (`DvbDashRule`: a "shall" is an error; a "should", an exclusion or a construct a player may ignore is a warning) |


### HLS validator rules

| ID | Severity | Description | Clause |
|---|---|---|---|
| `hls-parse-error` | Error | Playlist fails to parse as valid HLS | §4 |
| `hls-missing-extm3u` | Error | First non-empty line is not `#EXTM3U` | §4.4.1.1 |
| `hls-missing-targetduration` | Error | Media playlist with segments lacks TARGETDURATION | §4.4.3.1 |
| `hls-extinf-exceeds-target` | Error | EXTINF duration exceeds TARGETDURATION | §4.4.3.1 |
| `hls-part-duration-range` | Error | Part duration above PART-TARGET, or below 85% of it (exemptions apply to the lower bound only) | §4.4.4.9 |
| `hls-preload-hint-with-endlist` | Error | PRELOAD-HINT in a playlist with ENDLIST | §4.4.5.3 |
| `hls-skip-without-can-skip-until` | Error | EXT-X-SKIP without CAN-SKIP-UNTIL in SERVER-CONTROL | §4.4.5.2, §4.4.3.8 |
| `hls-malformed-daterange` | Error | DATERANGE line fails `DateRange::parse_tag_line` | §4.4.5.1 |
| `hls-program-date-time-invalid` | Warning | EXT-X-PROGRAM-DATE-TIME is not an ISO 8601 date-time (a bare date is not one): the parser drops the tag and the segment has no program date time | RFC 8216 §4.3.2.6 |
| `hls-media-missing-type` | Error | EXT-X-MEDIA has no TYPE | §4.4.6.1 |
| `hls-media-invalid-type` | Error | EXT-X-MEDIA has an unknown TYPE | §4.4.6.1 |
| `hls-media-missing-group-id` | Error | EXT-X-MEDIA has no GROUP-ID | §4.4.6.1 |
| `hls-media-missing-name` | Error | EXT-X-MEDIA has no NAME | §4.4.6.1 |
| `hls-media-duplicate-name` | Error | Two members of one (TYPE,GROUP-ID) group share NAME | §4.4.6.1.1 |
| `hls-media-duplicate-default` | Error | More than one DEFAULT=YES in a (TYPE,GROUP-ID) group | §4.4.6.1.1 |
| `hls-media-default-without-autoselect` | Error | DEFAULT=YES with explicit AUTOSELECT=NO | §4.4.6.1 |
| `hls-media-invalid-boolean` | Error | DEFAULT/AUTOSELECT/FORCED is neither YES nor NO | §4.4.6.1 |
| `hls-media-forced-on-non-subtitles` | Error | FORCED appears on a non-SUBTITLES rendition | §4.4.6.1 |
| `hls-media-bit-depth-on-non-audio` | Error | BIT-DEPTH appears on a non-AUDIO rendition | §4.4.6.1 |
| `hls-media-sample-rate-on-non-audio` | Error | SAMPLE-RATE appears on a non-AUDIO rendition | §4.4.6.1 |
| `hls-media-invalid-stable-rendition-id` | Error | STABLE-RENDITION-ID uses a character outside `[a-zA-Z0-9+/=._-]` | §4.4.6.1 |
| `hls-media-missing-instream-id` | Error | TYPE=CLOSED-CAPTIONS has no INSTREAM-ID | §4.4.6.1 |
| `hls-media-invalid-instream-id` | Error | CLOSED-CAPTIONS INSTREAM-ID is not CC1..CC4 or SERVICE1..63 | §4.4.6.1 |
| `hls-media-invalid-other-instream-id` | Error | INSTREAM-ID outside CLOSED-CAPTIONS uses a character outside `[A-Za-z0-9.]` | §4.4.6.1 |
| `hls-media-closed-captions-uri` | Error | URI appears on TYPE=CLOSED-CAPTIONS | §4.4.6.1 |
| `hls-media-invalid-language` | Error | LANGUAGE/ASSOC-LANGUAGE is not a BCP 47 language tag | §4.4.6.1 |
| `hls-media-missing-language` | Error | Apple authoring item 8.10: LANGUAGE missing on a non-VIDEO rendition | Apple 8.10 |
| `hls-media-accessibility-not-autoselect` | Error | Accessibility subtitles without AUTOSELECT=YES | Apple 4.6 |
| `hls-media-accessibility-characteristics` | Error | Partially marked deaf/hard-of-hearing subtitles | Apple 4.5 |
| `hls-media-forced-not-autoselect` | Warning | Forced subtitles without AUTOSELECT=YES | Apple 5.11 |
| `hls-media-dangling-group` | Error | Variant/I-frame variant names a group no EXT-X-MEDIA of matching TYPE declares | §4.4.6.2, §4.4.6.3 |
| `hls-media-cc-none-mixed` | Error | CLOSED-CAPTIONS=NONE used on some but not all variants | §4.4.6.2 |
| `hls-media-autoselect-not-distinct` | Warning | Two AUTOSELECT=YES members of one group have identical selection attributes | §4.4.6.1.1 |
| `hls-media-group-members-differ` | Error | Same-TYPE groups have different member sets, or corresponding members differ in attributes other than URI, CHANNELS, BIT-DEPTH, STABLE-RENDITION-ID, INSTREAM-ID and SAMPLE-RATE; GROUP-ID and NAME are identities | §4.4.6.1.1 |

### HLS cross-reload rules

| ID | Severity | Description | Clause |
|---|---|---|---|
| `hls-reload-media-sequence` | Error | EXT-X-MEDIA-SEQUENCE never decreases; a rise matches the number of segments removed from the start | §6.2.2 [6.2.2-M2], [6.2.2-M3] |
| `hls-reload-discontinuity-sequence` | Error | EXT-X-DISCONTINUITY-SEQUENCE never decreases; in overlapping windows a rise must match, and an unchanged value must not hide, a discontinuity tag leaving | §6.2.2 [6.2.2-M10], [6.2.2-M11] |
| `hls-reload-segment-immutable` | Error | A segment keeps URI, duration and discontinuity flag at its media sequence number | §6.2.1 [6.2.1-M10] |
| `hls-reload-target-duration` | Error | EXT-X-TARGETDURATION is stable | §6.2.1 [6.2.1-M13] |
| `hls-reload-removal-order` | Error | Segments are removed only from the start, including across EXT-X-SKIP deltas | §6.2.1 [6.2.1-M10], §6.2.2 [6.2.2-M5] |
| `hls-reload-endlist-stable` | Error | EXT-X-ENDLIST is never removed | §6.2.1 [6.2.1-M10] |
| `hls-reload-after-endlist-immutable` | Error | Nothing changes after EXT-X-ENDLIST, for any playlist type | §6.2.1 [6.2.1-M10] |
| `hls-reload-playlist-type` | Error | Playlist type may not appear or disappear between reloads | §6.2.1 [6.2.1-M11], [6.2.1-M12], §6.2.2 [6.2.2-M12] |
| `hls-reload-event-append-only` | Error | EVENT playlists only append; no removal or mutation | §6.2.1 [6.2.1-M12] |
| `hls-reload-vod-immutable` | Error | VOD playlists never change | §6.2.1 [6.2.1-M11] |
| `hls-reload-msn-removal-count` | Error | In overlapping windows the media sequence increase equals the number of segments removed from the start; disjoint windows are judged only for monotonicity | §6.2.2 [6.2.2-M2], [6.2.2-M3] |
| `hls-reload-limit` | Error | Playlist exceeds the caller's reload tracking bound | Caller's bound |
| `hls-reload-truncated` | Error | Per-reload finding cap reached; states how many findings were dropped | Caller's bound |

Public types: `Diagnostic` (trait), `Finding`, `Report`, `Severity`, `Location`
(`new`, `at_pid`, `at_track`) with its `StreamLocator` (`Ts`/`Track`/`Unknown`),
`run_all`, and for live monitoring `WatchState`
(`new`, `snapshot`, `observe_hls_reload`), `HlsReloadState`, `HlsReloadLimits`, `WatchSnapshot`, `ConformanceSample`, `PidFlag`.

## CLI

The binary lives behind the opt-in `cli` feature (the `[[bin]]` declares
`required-features = ["cli"]`), so installing it must name the feature:

```console
$ cargo install media-doctor --features cli
```

Under 0.16 and earlier `cli` was a default feature and the bare
`cargo install media-doctor` was enough; since 0.17 it builds only the library
and installs no binary.

```text
$ media-doctor --help
DVB/MPEG-TS diagnostics harness

Usage: media-doctor <COMMAND>

Commands:
  check       Run diagnostic checks against a Transport Stream
  check-hls   Validate an HLS playlist (.m3u8)
  check-dash  Validate a DASH MPD (.mpd)
  watch       Continuously ingest a live UDP MPEG-TS feed, serving Prometheus metrics
  help        Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version

$ media-doctor check --help
Run diagnostic checks against a Transport Stream

Usage: media-doctor check [OPTIONS] --input <INPUT>

Options:
  -i, --input <INPUT>  Input Transport Stream file
      --json           Emit JSON report on stdout instead of human text
      --plugin <NAME>  Decode each data-track sample through a compiled-in payload plug-in, printing the values per sample (repeatable). An unknown name is a usage error listing the plug-ins this build carries; with `--json` the decoded values go to stderr so the report on stdout stays valid JSON
      --max-findings <N>  Findings kept in the report (default 10000); further findings of a rule are counted and summarised
  -h, --help           Print help
```

A data track (camera telemetry, KLV metadata) reaches the tools as opaque
bytes. `--plugin <name>` selects a compiled-in payload plug-in and prints each
claimed sample's decoded values. With the `motion-imagery-metadata` feature on,
`--plugin motion-imagery-metadata` reads MISB ST 0601 data-track samples through
transmux's lazy `Sample::misb()` typed view; without it no plug-in is compiled
in and the option reports that none is available. The library's `payload`
module takes any `transmux::payload::PayloadDecoder`.

Runnable library examples (committed fixtures, no network): `check_ts` runs the TS diagnostic harness over a capture and prints a per-rule tally; `check_playlists` lints the committed `fixtures/hls/*.m3u8` set with `check_hls_playlist`; `check_mpd` validates DASH MPDs; `check_mp4` checks an MP4's codec signalling; `watch_offline` (feature `metrics`) feeds the `watch` state from a file and renders its Prometheus text.

```console
$ cargo run -p media-doctor --example check_ts --all-features
$ cargo run -p media-doctor --example check_playlists --all-features
```

Example invocations on committed fixtures (run from the repository root):

```console
$ media-doctor check --input fixtures/ts/h264-aac.ts
No issues found.

$ media-doctor check --input fixtures/ts/h264-aac.ts --json
{
  "findings": []
}

$ media-doctor check --input fixtures/ts/m6-single.ts      # a capture with real faults
Findings: 901 error(s), 0 warning(s), 0 info(s)
   1. [error] [cc-anomaly] packet=4 pid=0x0083 PID 0x0083: expected CC=1, got CC=0 (not a legal duplicate or signalled discontinuity)
...

$ media-doctor check-hls --input fixtures/hls/bad-extinf.m3u8
Findings: 1 error(s), 0 warning(s), 0 info(s)
   1. [error] [hls-extinf-exceeds-target] packet=4 pid=0x0000 EXTINF duration 15 (rounded to 15) exceeds TARGETDURATION 10 — §4.4.3.1

$ media-doctor check-dash --input fixtures/dash/manifest.mpd
No issues found.
```

`check`, `check-hls` and `check-dash` exit 1 when the report holds an error (`--json` included; the report is printed first) and 0 otherwise; `--warnings-as-errors` makes a warning fail the run as well. An unreadable input is also exit 1, with an `error:` line on stderr.

### `watch`: live compliance probe (issue #665)

```console
$ media-doctor watch --udp 239.1.1.1:5000 --metrics-addr 127.0.0.1:9090
```

Ingests a raw MPEG-TS-over-UDP feed (unicast or multicast: the address's
multicast-range membership decides whether the socket joins a group) and serves
an always-current snapshot as Prometheus text on `GET /metrics`.

| Flag | Default | Meaning |
|---|---|---|
| `--udp <host:port>` | required | UDP address to listen on |
| `--metrics-addr <host:port>` | `127.0.0.1:9090` | HTTP address serving `GET /metrics` |
| `--metrics-max-conns <n>` | `32` | metrics connections served at once; a connection beyond the cap is closed at accept |
| `--metrics-io-timeout-ms <ms>` | `5000` | total time a metrics connection may take, so a dribbling client cannot hold a slot |
| `--udp-rcvbuf <bytes>` | OS default | requested `SO_RCVBUF` (a warning is printed if the kernel grants less) |
| `--udp-reuse-addr` | off | `SO_REUSEADDR` (lets several probes share a multicast port) |
| `--udp-interface <ipv4\|index>` | OS choice | interface for the multicast join: IPv4 address (IPv4 groups) or interface index (IPv6 groups) |

| Metric | Kind | Source |
|---|---|---|
| `media_doctor_packets_total` | counter | well-formed TS packets processed |
| `media_doctor_datagrams_total` | counter | datagrams fed |
| `media_doctor_resync_events_total` / `media_doctor_dropped_bytes_total` | counter | TS resync (`mpeg_ts::resync::TsResync`) |
| `media_doctor_conformance_in_sync` | gauge | TR 101 290 monitor sync state |
| `media_doctor_conformance_events_total{indicator,priority}` | counter | full TR 101 290 indicator set (`dvb-conformance`), timed on wall-clock arrival |
| `media_doctor_scte35_events_total` / `media_doctor_scte35_open_events` | counter / gauge | `splice_insert` events / currently open |
| `media_doctor_pts_dts_anomalies_total` / `media_doctor_pts_dts_anomaly{pid}` | counter / gauge | non-monotonic decode timestamps |
| `media_doctor_codec_signalling_mismatch{pid}` | gauge | PMT-declared codec vs bitstream framing |
| `media_doctor_last_packet_clock_seconds` | gauge | elapsed ingest time of the last packet |

Scope: UDP only (SRT would need `srt-runtime`'s engine and is a follow-up).
`PcrCheck`/`CcAnomalyCheck` are not re-wired for `watch`: `ConformanceMonitor`
already computes the equivalent indicators from the same per-packet data. The
ingest/metrics core (`WatchState::feed_datagram` / `snapshot`) has no socket
dependency, so it is tested by feeding a real capture in UDP-sized chunks. The
text is produced by `metrics-exporter-prometheus` (`render_metrics`), the HTTP
side is `hyper` (`metrics_server`) and the bind is `socket2` (`udp`); the body is
re-rendered at most every 250 ms and once more when the feed goes quiet.

## Deferred manifest rules

Each spec-mandated rule not implemented has a stated reason, so an absence is
never mistaken for an oversight. Categories: **source not available** (spec text
not vendored, so any rule would be fabricated; vendored sources with deferred rules are marked "deferred"), **information not in manifest**
(needs fetched segments or cross-reload state), **model gap** (the `transmux`
parser does not carry the field).

### HLS (RFC 8216bis)

| Rule | Clause | Reason deferred |
|---|---|---|
| EXT-X-MAP cross-reference validity | §4.4.4.5 | Information not in manifest: needs the init segment |
| Open-segment closure / PART-HOLD-BACK consistency | §4.4.4.9 | Information not in manifest: cross-reload state and wall-clock |
| Variant URI cross-reference (master to media) | §4.4.4.1, §6.2.4 | Information not in manifest: needs referenced playlists |

### DASH (ISO/IEC 23009-1)

| Rule | Clause | Reason deferred |
|---|---|---|
| SegmentTemplate `@media` / `@initialization` URL-identifier validity | §5.3.9.4.2 | Information not in manifest |
| `@presentationTimeOffset` / `@timescale` coherence with segment data | §5.3.9.2.3 | Information not in manifest |
| ServiceDescription / Latency validity | §5.3.10 | Model gap: `transmux::Mpd` does not parse them |
| `@bandwidth` vs codecs plausibility | §5.3.5.2 | Model gap |
| BaseURL resolution | §5.6 | Information not in manifest: network fetch |
| `@id` collisions across AdaptationSets | §5.3.2 | Rare in practice; low-priority additive check |
| Profile / interoperability-point validation | §8 | ISO 23009-1 §8 interoperability points: source not available (not vendored) |

### DVB-DASH (ETSI TS 103 285 V1.4.1)

| Rule | Clause | Reason deferred |
|---|---|---|
| No `<!DOCTYPE>` | 4.2.1 | Already a `dash-parse-error`: the MPD reader refuses a DOCTYPE |
| Remote Period without `@xlink:actuate` | 4.2.2 | Information not in manifest: needs the resolved remote element |
| Each Period conforms to 4.2.3 (live) or 4.2.6 (On Demand); `Period.SegmentTemplate` not in an On Demand Period | 4.2.2, 4.2.6 | Not checkable as a separate rule: a Period with any SegmentTemplate is read as live, so 4.2.6 cannot be broken, and an AdaptationSet a live Period cannot address gets `dvb-dash-live-addressing` |
| AdaptationSet with a `ContentComponent` | 4.2.4, 4.2.7 | Model gap: `broadcast_dash` does not carry `ContentComponent` |
| Representation or AdaptationSet with a `FailoverContent` | 4.4 | Model gap: `broadcast_dash` does not carry `FailoverContent` |
| `@scanType` when pictures are interlaced; `@par`/`@sar` when the picture aspect ratio is not 16:9 | 4.4 | Information not in manifest: needs the coded pictures |
| Segment format constraints; subtitle segment size; each video and audio subsegment at most 15 s | 4.3, 4.5 | Information not in manifest: needs the segments |
| MPD update constraints | 4.8 | Information not in manifest: cross-reload state |

### Not spec requirements (so not deferred rules)

`EXT-X-VERSION` position: RFC 8216 §4.3.1.2 says VERSION "applies to the entire
Playlist file" with no position requirement (unlike `EXT-X-MEDIA-SEQUENCE` and
`EXT-X-DISCONTINUITY-SEQUENCE`, which must precede the first segment). A
validator that flags a conformant playlist is worse than none.

## Design notes

- **Findings, not panics.** Every rule has a stable `rule_id`; malformed input is
  a finding (`hls-parse-error`, `dash-parse-error`), never a crash.
- **One reading of the spec.** Legal duplicates are `mpeg_ts::ts_dup`
  (shared with `dvb-conformance` and `ts-fix`, issue #956); PCR wrap arithmetic is
  `clock33` (`workspace-guards/tests/guards/clock33.rs`); HLS syntax is `broadcast-hls`.
- **Independent oracle.** `tests/mediastreamvalidator_oracle.rs` (macOS, skips
  loudly elsewhere) feeds packager output to Apple's `mediastreamvalidator`.
- **Allocation-bounded.** `CcAnomalyCheck` keeps a fixed 188-byte array per PID,
  so a clean stream is O(PIDs) allocations (`tests/cc_anomaly_allocs.rs`).
- `no_std` + `alloc` library; the CLI, `net` and `metrics` features are std-only.
  Public enums carry `name()` and `Display`.

## Related crates

Depends on `broadcast-common`, `mpeg-ts`, `transmux`, `broadcast-hls`,
`dvb-conformance` (and `container-probe` for the CLI). Used by `compliance-probe`
for its structural checks. Independently versioned.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
