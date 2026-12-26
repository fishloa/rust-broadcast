# transmux

[![Crates.io](https://img.shields.io/crates/v/transmux.svg)](https://crates.io/crates/transmux)
[![docs.rs](https://img.shields.io/docsrs/transmux)](https://docs.rs/transmux)

Any-to-any media **container** muxing hub. Demux TS, fMP4/CMAF, progressive MP4, MPEG-PS, WebM/Matroska, FLV or RTMP into one streaming `DemuxEvent` vocabulary (a `TrackSpec` plus coded `Sample`s, one at a time), and mux from it to CMAF/fMP4, progressive MP4, TS, Matroska, FLV, RTMP, HLS (CMAF, TS and low-latency), DASH (including low-latency) or Smooth Streaming.

## What it does / what it does not

**Does:** parse containers into one streaming IR and write it into any other container, so every input composes with every output except the codecs a container has no published carriage for (Vorbis outside WebM/Matroska; AV1, VP9, Opus, FLAC and subtitles in TS; the [coverage matrix](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md) lists each). Around that it provides streaming segmenters (CMAF, LL-HLS parts, TS-HLS, LL-DASH chunks), IR timeline transforms (rebase, offset, discontinuity gap, splice and concat for SSAI, trick-play track derivation), CENC (`cenc`, `cens`, `cbc1`, `cbcs`) decrypt and encrypt with DASH and HLS DRM signalling, HLS Sample-AES, RTP and RTCP packetising with SDP helpers, KLV metadata, and a structural fMP4/CMAF conformance validator. A `cli`-gated `transmux` binary wires it into a packager.

AV1 subsample encryption follows the AV1 ISO Media binding v1.3.0 §4.1.
Callers supply the OBU/tile walk bounds with `EncryptConfig::with_av1_limits`;
`CencEncryptStage` writes per-tile clear/protected ranges under `cenc` and
`cbcs`, with GPAC's `gp-cenc-av1.mp4` and `gp-cbcs-av1.mp4` maps as the oracle
and Bento4, GPAC and FFmpeg decryption of our output as the interop gate.
`cens` and `cbc1` have no AV1 map in the binding and stay refused under
`SubsamplePolicy::Video`; whole-sample protection remains available.

VP9 subsample maps keep every frame's uncompressed header and the superframe
index clear (`cenc` block-aligns the protected part); `cens` and `cbc1` are
refused for VP9 under `SubsamplePolicy::Video` as for AV1.

**Does not:** encode or decode media. It parses codec *config headers* (SPS/PPS/VPS, AAC `AudioSpecificConfig`, AC-3 BSI, EBML and box config — the bitstream parsers themselves live in `broadcast-bitstream`, including the AAC, AC-3/E-AC-3, DTS and MHAS ones) only far enough to build container boxes and derive metadata (dimensions, profile, sample rate, the `codecs=` string). Compressed samples are opaque `bytes::Bytes` copied through byte for byte. It also does not do ABR ladders, transcoding, DRM licence acquisition, or HLS/DASH delivery (see `hls-runtime` and `multimux`). HLS *playlist syntax* lives in `broadcast-hls`; transmux's `ts_hls` and `ll_hls` segmenters produce container bytes and playlist values and depend on it.

**The exceptions to any-to-any:** WebM's Vorbis tracks have no published ISOBMFF carriage (the `esds` object type 0xDD layout some tools write is a de facto format with no specification, and is not implemented), so they cannot enter the fMP4/CMAF, progressive-MP4, DASH, HLS or Smooth mux path (`Error::UnsupportedCodec`); only `WebM -> WebM` or Matroska round-trips them. WebM's VP8 goes to MP4/CMAF/DASH/HLS as a `vp08` entry with `vpcC` (VP Codec ISO Media File Format Binding); a VP8 stream with hidden altref frames cannot be carried by that binding. Other limits per output are in the matrix below.

## Standards, containers and codecs

The standards table, input x output matrix and codec matrix are in [`docs/COVERAGE.md`](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md), with the verified cell-by-cell CLI evidence and the carriage exceptions.

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | `std::error::Error` impls and every XML path (DASH and LL-DASH MPD generate and parse, Smooth, PlayReady WRMHEADER on `quick-xml`), `jiff` durations. Without it the crate is `no_std` + `alloc`. |
| `serde` | no | `Serialize` on box types and IR types. |
| `cenc` | yes | CENC and CBCS crypto (`aes`, `ctr`, `cbc`, with `zeroize` and constant-time key compare). DRM signalling does not need it. |
| `flv` | yes | The FLV container spoke: `FlvMuxStage`, `StreamingFlvDemux`, and the RTMP signalling that carries FLV, over `rtmp-runtime`'s wire layer. Enhanced RTMP v2 (E-RTMP) bodies carry HEVC, VVC, AV1, VP9, VP8, Opus, FLAC, AC-3, E-AC-3 and MP3, and multitrack streams map each `trackId` to its own track. |
| `rtp` | yes | The RTP/RTCP spoke: `RtpPacketiserStage`, `RtpStreamDepacketiser`, the RTCP packet types and the A/V alignment helper, over `rtp-packet`. The payload-format types and clock constants the IR and the SDP path share stay available without it. |
| `ps` | yes | The MPEG-2 Program Stream demux stage `StreamingPsDemux`, over `mpeg-ps`. |
| `matroska` | yes | The EBML/Matroska/WebM spoke: `MatroskaDemux` and `MkvMuxStage`, over `broadcast-matroska`. |
| `hls` | yes | The HLS segmenters (`StreamingTsHlsSegmenter`, `LlHlsSegmenter`), the `HlsPackager` playlist renderer and the HLS `INSTREAM-ID` half of caption detection, over `broadcast-hls`. |
| `captions` | yes | Caption presence detection (`caption_detect`): the `cc_data()` triplet walk and the CEA-608/708 service decoders from `cc-data`. |
| `cpix` | no | `cpix::plan`: DASH-IF CPIX 2.3 usage rules choose one content key per track and yield the KID, key, scheme, IV, `pssh` boxes and the `KeyMap` the CENC stages take, over `broadcast-cpix`; implies `std` and `cenc`. Every document needs the caller's `TrustedTransport`, because CPIX signatures are not verified. |
| `sample-aes` | no | HLS Sample-AES and whole-segment AES-128; implies `cenc` and `hls`. |
| `codec` | no | The codec seam in the pipeline: `TranscodeStage` over `broadcast-codec`'s `Decoder`/`Encoder` traits, and the `TrackSpec` <-> `CodecParameters` conversions. Adds a dependency on that crate only — never on a codec. Not implied by `cli` or any other feature. |
| `motion-imagery-metadata` | no | `Sample::misb()`, a lazy typed MISB ST 0601 view of a KLV sample through the `motion-imagery-metadata` crate. Off by default: no container path decodes a payload unless the caller asks. |
| `cli` | no | The `transmux` binary (`clap`, `container-probe`; implies `std` and every container spoke). |

Every container spoke is a feature, so a consumer that repackages fMP4 or TS only
can turn the rest off: `features = ["std"]` with `default-features = false`
compiles the IR plus the MP4/TS paths, with no FLV, RTP, Program Stream,
Matroska, HLS or caption code.

## Transcoding (the `codec` feature)

The crate still never encodes or decodes media. What the `codec` feature adds is
the *place* a codec plugs in, so adding one later is additive:

- `TranscodeStage` runs **one track** through a caller-supplied
  `broadcast_codec::Decoder` and `Encoder` — typically chosen from a
  `broadcast_codec::Registry` built from adapter crates outside this workspace.
  It holds no codec knowledge: it matches no codec id and parses no bitstream.
  Every other track passes through untouched and in order.
- A codec change is a property of the whole track. The stage holds its output
  until the encoder reports the parameters that name the new codec, then
  announces the track once — built from those parameters — before its first
  sample, so the muxer's init segment, PMT or file header describes the output
  rather than the input. It flushes decoder then encoder at end of stream and
  on a track removal, and its pre-announcement window is the caller's
  (`pending_limit`, a required argument).
- `codec_parameters_from_track` / `track_spec_from_codec_parameters` are the
  two conversions. Both are total: a track description the seam cannot carry
  (an MPEG audio layer, a DTS sample entry, Vorbis, a subtitle or data
  track) or a parameter set this crate cannot describe (PCM) is a typed error
  naming the missing fact, never a guess.

It is **not** a transcoder on its own: no decoder or encoder ships here, and no
crate in this workspace depends on one. A binary that transcodes links its own
adapter (see `docs/superpowers/specs/2026-11-26-bitstream-and-codec-seam-design.md`
§7.4 for the wall that keeps FFmpeg out of this graph).

Where a caller inserts a stage between the demuxer and a muxer:

| assembly | insertion point |
|---|---|
| the CLI | `cli::run_seekable_with(reader, container, total_len, opts, emit, transform, hold_limit)` |
| `test-harness`'s `Repackage` | `Repackage::run_transformed(fmp4, transform, hold_limit)` |
| any hand-written pipeline | `mux_stage::MuxChain`, which holds a stage's output until every announced track has been re-announced (so a muxer builds its header from the final set) |
| `media-plane`'s ingest | wrap the `IngestSession`: it is a `Stage`, so a wrapper needs no change to the driver, the trunk or the segmenter |

`serde` is opt-in and off by default; enable it explicitly:

```toml
transmux = { version = "0.35", features = ["serde"] }
```

## Quick start

Stream a real H.264 plus AAC broadcast capture through the demuxer into a CMAF muxer, render a DASH manifest, and mux it back to TS (the file is re-read per pass, never held):

```rust
use broadcast_core::stage::{Instant, Stage};
use std::io::Read;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{
    CmafMuxStage, DashPackager, DemuxEvent, FragmentCut, StreamingTsDemux, TrackSpec, TsMuxStage,
};

/// The caller's bounds for one TS demuxer: 4 MiB of probe backlog per PID,
/// 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed, 1 MiB of degraded
/// events, 512 programmes, 2048 elementary PIDs and 64 MiB of PES bytes held.
fn demuxer() -> StreamingTsDemux {
    let limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);
    StreamingTsDemux::new(limits).with_strict_pmt_order()
}

/// Stream a TS file through the demuxer in 64 KiB reads, handing each event to `on_event`.
fn stream(path: &str, mut on_event: impl FnMut(DemuxEvent)) {
    let mut file = std::fs::File::open(path).unwrap();
    let mut demux = demuxer();
    let mut chunk = vec![0u8; 64 << 10];
    loop {
        let read = file.read(&mut chunk).unwrap();
        if read == 0 {
            demux.finish().unwrap();
        } else {
            demux.feed(&chunk[..read]).unwrap();
        }
        while let Some(event) = demux.poll_event() {
            on_event(event);
        }
        if read == 0 {
            break;
        }
    }
}

/// A muxer wants its whole track set before the first sample, so one pass over the
/// file learns the tracks (dropping every sample) and a second feeds the muxer:
/// the file is re-read, never held.
fn run<S>(path: &str, stage: &mut S, specs: &mut Vec<TrackSpec>, mut sink: impl FnMut(MuxOutput))
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput, Error = transmux::Error>,
{
    stream(path, |event| match event {
        DemuxEvent::TrackAdded(spec) => specs.push(spec),
        DemuxEvent::TrackUpdated(spec) => {
            if let Some(known) = specs.iter_mut().find(|s| s.track_id == spec.track_id) {
                *known = spec;
            }
        }
        _ => {}
    });
    for spec in specs.iter() {
        stage
            .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
            .unwrap();
    }
    stream(path, |event| {
        if let DemuxEvent::Sample { track_id, sample, .. } = event {
            stage
                .feed(MuxInput::Sample { track: track_id, sample }, Instant::ZERO)
                .unwrap();
            while let Some(output) = stage.poll() {
                sink(output);
            }
        }
    });
    stage.finish().unwrap();
    while let Some(output) = stage.poll() {
        sink(output);
    }
}

let mut specs = Vec::new();
// The application states what it will hold for one fragment; the library has no default.
let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_depth(16)
    .with_max_moov_bytes(256 << 20)
    .with_max_samples_per_track(50_000_000)
    .with_max_sample_bytes(64 << 20)
    .with_max_fragment_bytes(64 << 20)
    .with_max_metadata_item_bytes(16 << 20)
    .with_max_items(1 << 20)
    .with_max_properties(1 << 20)
    .with_max_references(1 << 20)
    .with_max_fragment_samples(1 << 26)
    .with_max_item_ranges(1 << 20)
    .with_max_zero_width_trun_samples(1 << 20)
    .with_max_remembered_indexes(16)
    .with_max_carried_box_bytes(0)
    .with_max_resync_scan_bytes(64 << 20)
    .with_max_mdat_ranges_per_fragment(1 << 16)
    .with_max_top_level_boxes(1 << 20);
let mut stage = CmafMuxStage::new(
    transmux::rtp::VIDEO_CLOCK_TIMESCALE,
    FragmentCut::OnFlush,
    1,
    limits,
);
let mut log = transmux::segment_log::SegmentSummaryLog::with_capacity(transmux::segment_log::LogCapacity::Unbounded);
let mut bytes = 0;
run("../fixtures/ts/h264-aac.ts", &mut stage, &mut specs, |output| match output {
    MuxOutput::Init(b) | MuxOutput::Bytes(b) => bytes += b.len(),
    MuxOutput::Segment(segment) => {
        bytes += segment.bytes.len();
        log.push(&segment).unwrap();
    }
    _ => {}
});
assert!(specs.len() >= 2, "an H.264 video and an AAC audio track");
assert!(bytes > 1000);

let mpd = DashPackager::new(core::time::Duration::from_secs(2)).render(&specs, &log).unwrap();
assert!(mpd.contains("<MPD"));

// And back: the TS muxer stage is the byte-level inverse of the demuxer. Its output
// is fed to a second demuxer as it is produced, never gathered.
let mut stage = TsMuxStage::new(Some(transmux::DEFAULT_PSI_INTERVAL), u64::MAX, std::time::Duration::from_secs(10));
let mut again = demuxer();
let mut added = 0;
run("../fixtures/ts/h264-aac.ts", &mut stage, &mut Vec::new(), |output| {
    if let MuxOutput::Bytes(chunk) = output {
        again.feed(&chunk).unwrap();
        while let Some(event) = again.poll_event() {
            added += usize::from(matches!(event, DemuxEvent::TrackAdded(_)));
        }
    }
});
again.finish().unwrap();
while let Some(event) = again.poll_event() {
    added += usize::from(matches!(event, DemuxEvent::TrackAdded(_)));
}
assert_eq!(added, specs.len());
```

For a live source `Segmenter` owns the segment-cutting state machine (a `Stage` over `MuxInput`: feed samples, `poll` segments, `MuxInput::Flush` at end of stream); `StreamingTsDemux` is the incremental demux (`feed`, `poll_event`, `finish`) and `Mp4Demux` is its MP4 counterpart (a `Stage` over `Mp4Input::{At, Next, Eof}`) - drain `poll` after every `feed`: the event queue is drained only by `poll_event`, and the `InputDegraded` diagnostics are capped by the caller's `TsDemuxLimits::max_degraded_events`. Runnable programs: `transmux_any_to_any` and `ssai_ad_stitch` (`cargo run -p transmux --example <name>`).

## Command-line packager (`cli` feature)

```console
$ cargo install transmux --features cli
$ transmux in.ts -o out.cmaf                                  # TS to CMAF, format inferred
$ transmux in.mp4 -o out.m3u8 -f hls --segment-duration 4     # MP4 to CMAF-HLS, 4 s segments
$ transmux in.ps -o out.mpd -f dash --ll                      # PS to low-latency DASH
$ transmux enc.mp4 -o dec.mp4 -f progressive --decrypt --key <KID>:<KEY>
$ transmux in.mp4 -o enc.mpd -f dash --encrypt cbcs --key-env CONTENT_KEY   # CONTENT_KEY=<KID>:<KEY>
$ cat in.ts | transmux - -o out.cmaf -f cmaf             # a forward-only stdin source streams
```

`transmux --help` (abridged):

```text
Usage: transmux [OPTIONS] --output <PATH> [IN]

  -i, --input <PATH>          Input media file (alternative to the positional <IN>; `-` reads stdin)
  -o, --output <PATH>         Output path (file, or the playlist/manifest path for HLS/DASH)
  -f, --format <FORMAT>       cmaf | hls | ts-hls | ll-hls | dash | ts | progressive | mkv | flv | smooth
                              (inferred from the extension: .m3u8 hls, .mpd dash, .ts ts,
                              .cmaf cmaf, .mp4 progressive, .mkv mkv, .flv flv, .ismc smooth;
                              ll-hls only with -f)
      --segment-duration <SECS>  Target segment duration in seconds [default: 6]
      --ll                    Low-latency variant where supported (LL-DASH)
      --utc-timing-url <URL>  DASH only: advertise MPD/UTCTiming with this URL
      --tracks <IDS>          Restrict to these track IDs (comma-separated)
      --data-identity <TRACK=SPEC>  Map a data track's identity (ts:<type>[:<desc-hex>], mp4:<handler>:<entry-hex>, matroska:<id>[:<private-hex>]); repeatable
      --decrypt               Decrypt CENC input (requires the cenc feature)
      --encrypt <SCHEME>      Encrypt with cenc or cbcs (cmaf, hls, ll-hls, dash outputs only), one key
      --key <KID>:<KEY>       16-byte KID and key as 32 hex digits each, repeatable, with --decrypt or --encrypt
      --key-file <PATH>       File of keys, one <KID>:<KEY> per line (blank and # lines skipped), repeatable
      --key-env <VAR>         Environment variable holding <KID>:<KEY>[,<KID>:<KEY>...], repeatable
      --damaged-units <POLICY>  TS units that lost packets or ended short: drop (default) or deliver-flagged
```

Every input is streamed: the CLI drives the container's streaming demux stage and writes each muxer output unit as it is produced, so neither the source nor the output has to fit in memory. `--format cmaf` cuts a fragment at the first anchor keyframe at or after `--segment-duration`, so a large file converts in bounded memory; an input shorter than one segment is one fragment, as before. `-` reads standard input and `-o -` writes the single binary formats to standard output; progressive MP4 needs a seekable input and output.

An opaque data track crosses container families only when mapped: `--data-identity <track>=ts:<stream_type>[:<descriptors-hex>]` (or `mp4:<handler>:<sample-entry-hex>`, `matroska:<codec_id>[:<codec-private-hex>]`) builds the `DataIdentityMap` a `DataIdentityStage` applies before the muxer; without it, a muxer of another family refuses the track with `DataIdentityMismatch` instead of dropping it silently.

Input detection uses `container-probe`, which scores structural evidence over the leading bytes (MPEG-TS including 192-byte M2TS and mid-packet captures, ISOBMFF, MPEG-PS, WebM and Matroska, FLV). A container it recognises but this CLI has no demuxer for (MXF, WAV, Ogg, ADTS, MP3, Annex B) is reported as unsupported, and an inconclusive probe asks for the format to be given explicitly.

The per-area implementation inventory, including validation evidence and the CMAF oracle results, is in [`docs/COVERAGE.md`](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md).

## Design notes

Container only, never a codec. Sans-IO pull and push APIs, zero-copy sample fan-out (`Bytes`), symmetric `Parse`/`Serialize` for every box with real-fixture round-trip gates, typed errors (`#[non_exhaustive]`, `FieldOverflow` for checked-width fields, `UnsupportedCodec`), large boxes written in the 64-bit `largesize` form past 4 GiB, hostile-input hardening (aggregate `trun` budget, `largesize` truncation guards) with fuzz targets, and content keys wiped on drop. A lexical no-hand-roll guard and a 2^33 clock guard apply.

## Related crates

Depends on `broadcast-common` (`Parse`/`Serialize` and the `Stage` contract), `broadcast-hls`, `isobmff`, `mpeg-ts`, `mpeg-pes`, `mpeg-ps`, `rtp-packet` (RTP and RTCP), `dvb-si` (typed PMT audio metadata) and optionally `container-probe`. Consumed by `media-plane` (IR and `TrackId`), `hls-runtime`, `rtmp-runtime` (dev), `multimux` and `media-doctor`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
