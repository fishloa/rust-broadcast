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

The standards table, input x output matrix and codec matrix are in [COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/COVERAGE.md), with the verified cell-by-cell CLI evidence and the carriage exceptions. Two pages cover one subject each: [transcoding (the codec feature)](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CODEC.md) and the [command-line packager](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CLI.md).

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
| `codec` | no | The codec seam in the pipeline: `TranscodeStage` over `broadcast-codec`'s `Decoder`/`Encoder` traits, and the `TrackSpec` <-> `CodecParameters` conversions. Adds a dependency on that crate only — never on a codec. Not implied by `cli` or any other feature. See [transcoding](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CODEC.md). |
| `motion-imagery-metadata` | no | `Sample::misb()`, a lazy typed MISB ST 0601 view of a KLV sample through the `motion-imagery-metadata` crate. Off by default: no container path decodes a payload unless the caller asks. |
| `cli` | no | The `transmux` binary (`clap`, `container-probe`; implies `std` and every container spoke). See [command-line packager](https://github.com/fishloa/rust-broadcast/blob/main/transmux/docs/CLI.md). |

Every container spoke is a feature, so a consumer that repackages fMP4 or TS only
can turn the rest off: `features = ["std"]` with `default-features = false`
compiles the IR plus the MP4/TS paths, with no FLV, RTP, Program Stream,
Matroska, HLS or caption code.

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


## Design notes

Container only, never a codec. Sans-IO pull and push APIs, zero-copy sample fan-out (`Bytes`), symmetric `Parse`/`Serialize` for every box with real-fixture round-trip gates, typed errors (`#[non_exhaustive]`, `FieldOverflow` for checked-width fields, `UnsupportedCodec`), large boxes written in the 64-bit `largesize` form past 4 GiB, hostile-input hardening (aggregate `trun` budget, `largesize` truncation guards) with fuzz targets, and content keys wiped on drop. A lexical no-hand-roll guard and a 2^33 clock guard apply.

## Related crates

Depends on `broadcast-common` (`Parse`/`Serialize` and the `Stage` contract), `broadcast-hls`, `isobmff`, `mpeg-ts`, `mpeg-pes`, `mpeg-ps`, `rtp-packet` (RTP and RTCP), `dvb-si` (typed PMT audio metadata) and optionally `container-probe`. Consumed by `media-plane` (IR and `TrackId`), `hls-runtime`, `rtmp-runtime` (dev), `multimux` and `media-doctor`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
