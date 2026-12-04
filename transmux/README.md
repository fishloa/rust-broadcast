# transmux

[![Crates.io](https://img.shields.io/crates/v/transmux.svg)](https://crates.io/crates/transmux)
[![docs.rs](https://img.shields.io/docsrs/transmux)](https://docs.rs/transmux)

Any-to-any media **container** muxing hub. Demux TS, fMP4/CMAF, progressive MP4, MPEG-PS, WebM/Matroska, FLV or RTMP into one streaming `DemuxEvent` vocabulary (a `TrackSpec` plus coded `Sample`s, one at a time), and mux from it to CMAF/fMP4, progressive MP4, TS, Matroska, FLV, RTMP, HLS (CMAF, TS and low-latency), DASH (including low-latency) or Smooth Streaming.

## What it does / what it does not

**Does:** parse containers into one streaming IR and write it into any other container, so every input composes with every output except the codecs a container has no published carriage for (Vorbis outside WebM/Matroska; AV1, VP9, Opus, FLAC and subtitles in TS; the matrix below lists each). Around that it provides streaming segmenters (CMAF, LL-HLS parts, TS-HLS, LL-DASH chunks), IR timeline transforms (rebase, offset, discontinuity gap, splice and concat for SSAI, trick-play track derivation), CENC (`cenc`, `cens`, `cbc1`, `cbcs`) decrypt and encrypt with DASH and HLS DRM signalling, HLS Sample-AES, RTP and RTCP packetising with SDP helpers, KLV metadata, and a structural fMP4/CMAF conformance validator. A `cli`-gated `transmux` binary wires it into a packager.

**Does not:** encode or decode media. It parses codec *config headers* (SPS/PPS/VPS, AAC `AudioSpecificConfig`, AC-3 BSI, EBML and box config — the bitstream parsers themselves live in `broadcast-bitstream`, including the AAC, AC-3/E-AC-3, DTS and MHAS ones) only far enough to build container boxes and derive metadata (dimensions, profile, sample rate, the `codecs=` string). Compressed samples are opaque `bytes::Bytes` copied through byte for byte. It also does not do ABR ladders, transcoding, DRM licence acquisition, or HLS/DASH delivery (see `hls-runtime` and `multimux`). HLS *playlist syntax* lives in `broadcast-hls`; transmux's `ts_hls` and `ll_hls` segmenters produce container bytes and playlist values and depend on it.

**The exceptions to any-to-any:** WebM's Vorbis tracks have no published ISOBMFF carriage (the `esds` object type 0xDD layout some tools write is a de facto format with no specification, and is not implemented), so they cannot enter the fMP4/CMAF, progressive-MP4, DASH, HLS or Smooth mux path (`Error::UnsupportedCodec`); only `WebM -> WebM` or Matroska round-trips them. WebM's VP8 goes to MP4/CMAF/DASH/HLS as a `vp08` entry with `vpcC` (VP Codec ISO Media File Format Binding); a VP8 stream with hidden altref frames cannot be carried by that binding. Other limits per output are in the matrix below.

## Standards supported

Editions: where a spec is vendored in `private/specs/` the edition is verified against `private/specs-md/INDEX.md`; otherwise the edition is the one the source module cites, marked "as cited".

| Standard | Edition | Scope here | Status | Notes |
|---|---|---|---|---|
| ISO/IEC 14496-12:2026 ISO base media file format | 2026 (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`) | Box framing (incl. 64-bit `largesize`, `uuid`), `moov`/`trak`/`stbl`, fragments (`moof`/`traf`/`trun`/`sidx`/`mfra`), `emsg`, `prft`, sample groups, `srat` | Full for the listed boxes | Every box has `Parse` and `Serialize` with byte-identical round trip |
| ISO/IEC 14496-1 / -14 / -15 / -30 | 2003 (-14), 2017 (-15), and as cited (-1, -30); private transcriptions | `esds`, AVC/HEVC/VVC config boxes, WebVTT and TTML sample entries | Full for the listed codecs | |
| ISO/IEC 13818-1 / ITU-T H.222.0 | 08/2023 (vendored) | PAT/PMT, PES, PCR, 33-bit timestamp unroll, stream types, ES_info passthrough (CA descriptors deliberately dropped on re-mux) | Full for demux and mux of the carriable codecs | |
| ISO/IEC 23009-1 MPEG-DASH | 2026, sixth edition (vendored; the packagers' table and clause citations follow it) | Static and dynamic MPD, `SegmentTemplate` (`$Number$`, `$Time$`), `SegmentTimeline`, `UTCTiming`, `InbandEventStream`, MPD parse | Partial | MPD syntax is read and written by `broadcast-dash`; the packagers here render it from the segment summary log |
| ETSI TS 103 285 DVB-DASH, DASH-IF IOP | TS 103 285 v1.4.1 (vendored); IOP v4.3 as cited | Subtitle `AdaptationSet`, timeline resolution | Partial | |
| CMAF (ISO/IEC 23000-19) | Text not held (partial previews only) | CMAF fMP4 muxing and the structural validator | Partial | Constraints from DASH-IF IOP v4.3 and CTA-5001-E (the free WAVE content specification) and from what GPAC, FFmpeg and Bento4 write; accepted by Apple `mediastreamvalidator` |
| ISO/IEC 23001-7 Common Encryption | Base text not held: verified against MPEG conformance files, Bento4 and GPAC (FFmpeg where it reads the form); held Amd 1 pages for `seig`/version 1 `senc`/`ienc`; W3C Note for `pssh` v1; AV1 binding 1.3.0 for AV1 | `cenc` (AES-CTR), `cens` (AES-CTR pattern), `cbc1` (AES-CBC) and `cbcs` (AES-CBC pattern); `senc`/`saiz`/`saio`/`tenc`/`pssh`/`sinf` | Full for the four schemes, single key; multi-key `cenc` and `cbcs` | Multi-key `cens`/`cbc1`, `cbc1` with an 8-byte IV, `sve1` and an OBU-aware AV1 subsample map are refused; Bento4 `cens` (pattern run on across subsamples) differs from GPAC, FFmpeg and MPEG's files, which the crate follows |
| Apple HLS: RFC 8216 and `draft-pantos-hls-rfc8216bis` | RFC 8216; draft `-22` (vendored) | CMAF-HLS, TS-HLS, LL-HLS parts and preload hint, Sample-AES, `EXT-X-KEY` signalling | Partial | Playlist model in `broadcast-hls` |
| Microsoft [MS-SSTR] Smooth Streaming | Vendored `ms_sstr_smooth_streaming_protocol` | Manifest, fragments, `tfxd`, text streams, parse | Partial | H.264 video and AAC-LC audio (and text) only |
| RFC 3550 RTP/RTCP, RFC 6184 H.264, RFC 3640 AAC, RFC 6597 KLV, RFC 8866 SDP | RFC editions as numbered (3550, 3551, 6184 vendored) | Packetise and depacketise, SDP fmtp to codec config | Partial | Low-delay H.264 and one-AU-per-packet AAC for the live depacketiser |
| RFC 9559 Matroska, RFC 8794 EBML | Vendored | WebM and Matroska demux, MKV mux, laced blocks | Partial | |
| Adobe FLV v10.1 and RTMP 1.0 | Vendored | FLV demux and mux, RTMP chunk stream and AMF0 transport | Partial | H.264 and AAC only; the FLV demuxer silently skips other tracks |
| ITU-T H.264, H.265, H.266, H.262 | As cited (H.26x vendored) | SPS/PPS/VPS decode, `avcC`/`hvcC`/`vvcC`, NAL classification, keyframe detection | Config headers only | No slice or bitstream decode |
| ETSI TS 102 366 AC-3/E-AC-3, TS 103 190 AC-4, TS 102 114 DTS, ETSI TS 101 154 | TS 102 366 v1.4.1, TS 103 190-1 v1.4.1, TS 102 114 v1.6.1, TS 101 154 v2.10.1 (vendored) | `dac3`/`dec3`/`dac4`/`ddts`, BSI parse, E-AC-3 dependent substreams | Config headers only | |
| GY/T 420-2025 Annex A (AVS3 video and Audio Vivid), AVS2 | As cited | `av3c`, `lavc`/`la2c`, `av2c`, `dca3`, sample groups `telg`/`lrap`/`a3lg` | Partial | `lidx`, `av3l` and the `av3a` init-segment wiring are not modelled |
| SMPTE ST 336 | ST 336:2017 (vendored) | KLV over RTP (`packetise_klv`/`depacketise_klv`) only; the triplet itself is `broadcast_common::klv` | Its RTP carriage | |
| ITU-T H.265 Annex D (SEI 137/144), SMPTE ST 2086, SMPTE ST 2094-40 (HDR10+), Dolby Vision | As cited (H.265 vendored; ST 2094-40 and Dolby specs not vendored) | HDR10 static metadata (`HdrStaticMetadata`, `colr`/`mdcv`/`clli` boxes), HDR10+ dynamic metadata (`Hdr10PlusMetadata`), Dolby Vision `dvcC`/`dvvC` records and the TS `DOVI_video_stream_descriptor`, with the RFC 6381 `dvh1`/`dvhe` strings | Partial | Signalling and carriage only; no tone mapping, and Dolby Vision RPU payloads stay opaque |
| ETSI EN 300 743 / EN 300 706 DVB subtitles and teletext | Vendored | Recovered as opaque `Data` tracks on TS demux | Typed-opaque | Interpretation is in `dvb-subtitle` and `dvb-si` |

## Input x output matrix

Rows are the demux inputs, columns the mux outputs. A cell is "yes" when every codec the IR can carry from that input reaches that output, or lists the codecs that are rejected or dropped.

This table states what the library's muxers can carry. What the `transmux` binary does, cell by cell, is a test: `tests/it/cli_matrix.rs` runs 12 committed fixtures (TS, fMP4, progressive MP4, PS, Matroska/WebM, FLV; AVC, HEVC, MPEG-2 video, VP9, AAC, AC-3, MP2, Opus) into all 11 CLI outputs, reads each output back through the demuxer of its own container and compares it with the input's samples, and has `ffprobe` (and Apple's `mediastreamvalidator` for the HLS outputs, where installed) read it too. Each cell is a verified success, a typed refusal that names its reason, or a known defect with its issue (#4569 to #4573); a cell cannot be left out, and a defect mark that stops biting fails the test. RTMP is not a CLI output (a push is a connection, not a file; use `RtmpMuxStage` or `multimux`), and RTMP and RTP are not CLI inputs (they are sessions, proved through their own rigs).

| Input \ Output | CMAF/fMP4 | Progressive MP4 | TS | MKV | CMAF-HLS / LL-HLS | TS-HLS | DASH / LL-DASH | Smooth | FLV / RTMP (library) |
|---|---|---|---|---|---|---|---|---|---|
| MPEG-2 TS (`StreamingTsDemux`) | yes | yes | yes | AVC, HEVC, AAC, AC-3, E-AC-3 | yes | carriable TS codecs | yes | AVC + AAC | AVC + AAC |
| fMP4/CMAF (`Mp4Demux`) | yes | yes | carriable TS codecs only (others dropped, not an error) | listed MKV codecs | yes | carriable TS codecs | yes | AVC + AAC (+ text) | AVC + AAC |
| Progressive MP4 (`Mp4Demux`) | yes | yes | carriable TS codecs | listed MKV codecs | yes | carriable TS codecs | yes | AVC + AAC | AVC + AAC |
| MPEG-PS (`StreamingPsDemux`) | yes | yes | yes | listed MKV codecs | yes | carriable TS codecs | yes | AVC + AAC | AVC + AAC |
| WebM / Matroska (`MatroskaDemux`) | not Vorbis | not Vorbis | carriable TS codecs | yes (round-trips VP8 and Vorbis) | not Vorbis | carriable TS codecs | not Vorbis | AVC + AAC | AVC + AAC |
| FLV (`StreamingFlvDemux`) | yes | yes | yes | yes | yes | yes | yes | yes | yes |
| RTMP (rtmp-runtime session engine) | yes | yes | yes | yes | yes | yes | yes | yes | yes |

The `transmux` binary writes `cmaf`, `hls`, `ll-hls`, `ts-hls`, `dash` (with `--ll` for LL-DASH), `ts`, `progressive`, `mkv`, `flv` and `smooth` (`-f`, or the output extension `.m3u8`, `.mpd`, `.ts`, `.cmaf`, `.mp4`, `.mkv`, `.flv`, `.ismc`; LL-HLS only by `-f ll-hls`). It refuses, with a typed error, what has no carriage: AV1, VP9, VP8, Opus, FLAC and Vorbis in TS (`UnsupportedTsCodec`), a codec with no Matroska CodecID such as MPEG-2 video in Matroska (`UnsupportedMkvCodec`), anything but AVC and AAC in FLV (`FlvError::UnsupportedCodec`), anything but H.264, AAC-LC and `stpp`/`wvtt` in Smooth (`UnsupportedSmoothCodec`), progressive MP4 from standard input or to standard output, and any manifest output (HLS, LL-HLS, TS-HLS, DASH, Smooth) to standard output. Matroska and FLV may go to standard output, where the patched duration stays at its placeholder. Smooth fragments are written beside the manifest as `<stream>-<start time>.m4s`; a host serving them to a Smooth client maps those names to the manifest's `QualityLevels({bitrate})/Fragments(<stream>={start time})` template.

Protected input. A track under common encryption (any scheme, named or not) reaches the CMAF/fMP4, CMAF-HLS / LL-HLS and DASH / LL-DASH outputs as ciphertext with its `senc`/`sinf` signalling. Progressive MP4, TS, TS-HLS, MKV, FLV, RTMP, RTP and Smooth have no carriage for it in this crate, so `ProgressiveMuxStage` (and its `PlanPass`), `TsMuxStage`, `StreamingTsHlsSegmenter`, `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage`, `RtpPacketiserStage` and `SmoothSegmenter` refuse a protected track or sample with `Error::ProtectionNotCarried` instead of labelling ciphertext as clear media; decrypt first (`CencDecryptStage`, or `--decrypt --key` on the binary). `TrickPlayStage` keeps each sample's protection, so a derived track of protected input stays decryptable sample by sample. Key rotation and multi-key groups (`seig`, version 1 `senc`) repackage to CMAF/fMP4 without keys; the multi-key layout is grounded on ISO/IEC 23001-7:2016/Amd 1:2019 (the amendment's first 11 pages), except the 16-bit key index before each IV, where every conformance file differs from the printed 8 bits and this crate follows the files.

Edit lists. `Mp4Demux` applies each track's `elst` to the `dts` and `pts` it emits, so the start offset between tracks that an MP4 states (a leading empty edit, the media time the first media edit skips) survives every output. An edit list the shift cannot express (a non-continuous media edit, a rate other than one, a dwell) is reported as `DemuxEvent::Damage` and the rest still applies.

Notes. The TS-carriable codecs are AVC, HEVC, VVC, MPEG-2 video, AAC, MPEG-1/2 audio, AC-3, E-AC-3, AC-4, DTS, MPEG-H and opaque `Data`; AV1, VP9, Opus, FLAC, subtitles, VP8 and Vorbis have no TS mapping in this crate. `TsMuxStage` skips such a track when another track can be carried, and fails with `Error::UnsupportedTsCodec` (naming the codec and the reason) when none can: AV1 and Opus have a carriage defined only by an unpublished draft and are not implemented, and VP9 has no specified carriage. VVC is carried per ISO/IEC 13818-1 clause 2.23 (`stream_type` 0x33, an access unit delimiter per access unit, parameter sets repeated on IRAP access units; the demuxer builds the `vvcC` from the in-band parameter sets without a profile/tier/level record, so its RFC 6381 string is the bare `vvc1`). AC-4 is carried per ETSI TS 101 154 V2.10.1 §6.6/§6.7 (`stream_type` 0x06, `private_stream_1`, AC-4 sync frames, the `random_access_indicator` on sync frames, an AC-4 descriptor holding the `ac4_dsi`); the demuxer reads the `dac4` and the frame rate from that descriptor, so an AC-4 stream whose descriptor carries no `ac4_dsi` stays an opaque `Data` track, and every AC-4 frame is reported as a sync sample because the table of contents is not parsed. The MKV mux carries AVC, HEVC, VP9, VP8, AV1, AAC, Opus, Vorbis, AC-3 and E-AC-3. `FlvMuxStage` and `RtmpMuxStage` carry only AVC video and AAC audio and reject any other codec with `FlvError::UnsupportedCodec` (RTMP/FLV errors are `RtmpFlvError`); `SmoothPackager` likewise rejects everything but H.264, AAC-LC and text. the FLV demuxer skips non-AVC video and non-AAC audio with no track and no error, whereas the TS demuxer never drops a stream (unknown stream types become opaque `Data` tracks). Where a cell names only some codecs, whether a track outside that set is rejected or dropped is per output (for TS it is dropped); this README does not enumerate it for MKV. Live producers also exist: `Segmenter` (CMAF), `LlHlsSegmenter`, `StreamingTsHlsSegmenter`, `LlSegmenter` / `LlDashPackager`.

MPEG-H over TS: the synthesized `MPEG-H_3dAudio_descriptor` (H.222.0 Table 2-121) writes `interactivityEnabled` = 0 and `compatibleProfileSetsPresent` = 1 (no compatible-set list) because the IR carries neither. The descriptor's 6-bit `referenceChannelLayout` is taken from the `mhaC` byte; a value above `0x3F` cannot be represented there and is written as `0` (unspecified) instead of failing the mux.

## Codec matrix

Header parse and the container box only; no encode or decode.

| Codec | Sample entry and config | RFC 6381 string | Where it flows |
|---|---|---|---|
| H.264 / AVC | `avc1`/`avc2`/`avc3`/`avc4`, `avcC`, SPS/PPS decode (profile, level, chroma, bit depth, dimensions, interlace) | `avc1.PPCCLL` | all outputs |
| H.265 / HEVC | `hvc1`/`hev1`, `hvcC`, VPS/SPS/profile_tier_level | `hvc1.…` | all but Smooth and FLV |
| H.266 / VVC | `vvc1`/`vvi1`, `vvcC`, SPS | `vvc1.…` | ISOBMFF outputs and TS, not MKV |
| MPEG-2 video (H.262) | `mp4v`, `esds`, sequence header | `mp4v.61` | TS, ISOBMFF outputs |
| AV1, VP9 | `av01`/`av1C`; `vp09`/`vpcC` | `av01.…` | ISOBMFF outputs and MKV, not TS (no published TS carriage) |
| AVS2 / AVS3 video | `avs3`/`lav3`/`avst`/`lav2`, `av3c`, `lavc`/`la2c`, `av2c` | none | box level only |
| VP8 | WebM `V_VP8` (keyframe header dimensions); `vp08`/`vpcC` | `vp08.PP.LL.DD` | ISOBMFF outputs and MKV, not TS |
| AAC, HE-AAC (SBR/PS) | `mp4a`, `esds`, `AudioSpecificConfig`, ADTS | `mp4a.40.N` (`.5`, `.29` for HE) | all outputs |
| AC-3, E-AC-3 | `ac-3`/`dac3`, `ec-3`/`dec3`; dependent substreams (7.1, Atmos) | `ac-3`, `ec-3` | TS, ISOBMFF, MKV |
| AC-4 | `ac-4`/`dac4` | `ac-4` | ISOBMFF and TS |
| DTS | `dtsc`/`dtsh`/`dtsl`/`dtse`, `ddts` | `dtsc` | TS, ISOBMFF |
| MPEG-1/2 audio | `mp4a`, `esds`, frame header | `mp4a.6B`, `mp4a.69` | TS, ISOBMFF |
| MPEG-H 3D Audio | `mha1`/`mhm1`, `mhaC` | none | TS, ISOBMFF |
| Opus, FLAC | `Opus`/`dOps`, `fLaC`/`dfLa` | none | ISOBMFF and (Opus) MKV |
| Vorbis | WebM `A_VORBIS`, id header | none | WebM and MKV only |
| Audio Vivid / AVS3 audio | `dca3` (config only), `av3a` entry not wired into init segments | none | box level only |
| Subtitles WebVTT / TTML | `wvtt` / `stpp` carried in `CodecConfig::Subtitle`, with `sthd`/`nmhd`; `VttCueBox`, `VttAdditionalTextBox`, `parse_wvtt_sample` | `wvtt`, `stpp` | CMAF, DASH (`contentType="text"`), Smooth (`Type="text"`); a TS DVB or teletext track stays opaque `Data` and is unmuxable as a subtitle |
| CEA-608/708 | In-band SEI `cc_data` extraction (ATSC and GY/T 270) | n/a | interpretation lives in `cc-data` and `caption-convert` |
| Opaque `Data` | TS PES or section carriage, `stream_type` and `ES_info` kept verbatim | n/a | TS round trip |

**Encryption and DRM:** `cenc`, `cens`, `cbc1` and `cbcs` decrypt (`CencDecryptStage`, `KeyMap`) and encrypt (`CencEncryptStage`, which fills `TrackSpec::protection` and each sample's `Sample::protection` so the fragment writer emits `senc`/`saiz`/`saio` and `protect_init_segment` splices in `sinf`). `pssh` init data for Widevine (protobuf), PlayReady (PRO and WRMHEADER, `std`) and FairPlay (`skd://`) in `drm`. DASH `ContentProtection` is derived from `TrackSpec::protection`; HLS `EXT-X-KEY` comes from `broadcast_hls::cenc_ext_x_key`. Sample-AES and whole-segment AES-128 are in `sample_aes` (feature `sample-aes`).

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | `std::error::Error` impls and every XML path (DASH and LL-DASH MPD generate and parse, Smooth, PlayReady WRMHEADER on `quick-xml`), `jiff` durations. Without it the crate is `no_std` + `alloc`. |
| `serde` | no | `Serialize` on box types and IR types. |
| `cenc` | yes | CENC and CBCS crypto (`aes`, `ctr`, `cbc`, with `zeroize` and constant-time key compare). DRM signalling does not need it. |
| `flv` | yes | The FLV container spoke: `FlvMuxStage`, `StreamingFlvDemux`, and the RTMP signalling that carries FLV, over `rtmp-runtime`'s wire layer. |
| `rtp` | yes | The RTP/RTCP spoke: `RtpPacketiserStage`, `RtpStreamDepacketiser`, the RTCP packet types and the A/V alignment helper, over `rtp-packet`. The payload-format types and clock constants the IR and the SDP path share stay available without it. |
| `ps` | yes | The MPEG-2 Program Stream demux stage `StreamingPsDemux`, over `mpeg-ps`. |
| `matroska` | yes | The EBML/Matroska/WebM spoke: `MatroskaDemux` and `MkvMuxStage`, over `broadcast-matroska`. |
| `hls` | yes | The HLS segmenters (`StreamingTsHlsSegmenter`, `LlHlsSegmenter`), the `HlsPackager` playlist renderer and the HLS `INSTREAM-ID` half of caption detection, over `broadcast-hls`. |
| `captions` | yes | Caption presence detection (`caption_detect`): the `cc_data()` triplet walk and the CEA-608/708 service decoders from `cc-data`. |
| `sample-aes` | no | HLS Sample-AES and whole-segment AES-128; implies `cenc` and `hls`. |
| `codec` | no | The codec seam in the pipeline: `TranscodeStage` over `broadcast-codec`'s `Decoder`/`Encoder` traits, and the `TrackSpec` <-> `CodecParameters` conversions. Adds a dependency on that crate only — never on a codec. Not implied by `cli` or any other feature. |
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
transmux = { version = "0.34", features = ["serde"] }
```

## Quick start

Demux a real H.264 plus AAC broadcast capture once, then mux the same IR to CMAF, a DASH manifest and back to TS:

```rust
use broadcast_core::stage::{Stage, Instant};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{
    CmafMuxStage, DashPackager, DemuxEvent, FragmentCut, StreamingTsDemux, TrackSpec, TsMuxStage,
};

/// Drain the one streaming demuxer into its event vocabulary.
fn demux(bytes: &[u8]) -> Vec<DemuxEvent> {
    // The caller's bounds: no PES ceiling, 4 MiB of probe backlog per PID,
    // 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed, 1 MiB of degraded
    // events, 512 programmes, 2048 elementary PIDs and 64 MiB of PES bytes held.
    let limits = transmux::TsDemuxLimits::new(core::num::NonZeroUsize::MAX, 4 << 20, 64 << 20, 4 << 20, 1 << 20, 512, 2048, 64 << 20);
    let mut demux = StreamingTsDemux::new(limits).with_strict_pmt_order();
    demux.feed(bytes).unwrap();
    demux.finish().unwrap();
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    events
}

/// Feed an event stream to one muxer stage: every track first, then samples.
fn mux<S>(stage: &mut S, events: &[DemuxEvent], specs: &mut Vec<TrackSpec>) -> Vec<MuxOutput>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput, Error = transmux::Error>,
{
    for event in events {
        if let DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) = event {
            if let Some(existing) = specs.iter_mut().find(|s| s.track_id == spec.track_id) {
                *existing = spec.clone();
            } else {
                specs.push(spec.clone());
            }
        }
    }
    let mut out = Vec::new();
    for spec in specs.iter() {
        stage
            .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
            .unwrap();
    }
    while let Some(output) = stage.poll() {
        out.push(output);
    }
    for event in events {
        if let DemuxEvent::Sample { track_id, sample, .. } = event {
            stage
                .feed(
                    MuxInput::Sample { track: *track_id, sample: sample.clone() },
                    Instant::ZERO,
                )
                .unwrap();
            while let Some(output) = stage.poll() {
                out.push(output);
            }
        }
    }
    stage.finish().unwrap();
    while let Some(output) = stage.poll() {
        out.push(output);
    }
    out
}

let ts = std::fs::read("../fixtures/ts/h264-aac.ts").unwrap();
let events = demux(&ts);

let mut specs = Vec::new();
// The application states what it will hold for one fragment; the library has no default.
let limits = isobmff::Limits {
    max_depth: 16,
    max_moov_bytes: 256 << 20,
    max_samples_per_track: 50_000_000,
    max_sample_bytes: 64 << 20,
    max_fragment_bytes: 64 << 20,
    max_metadata_item_bytes: 16 << 20,
    max_items: 1 << 20,
    max_properties: 1 << 20,
    max_references: 1 << 20,
    max_fragment_samples: 1 << 26,
    max_item_ranges: 1 << 20,
    max_zero_width_trun_samples: 1 << 20,
    max_remembered_indexes: 16,
    max_carried_box_bytes: 0,
    max_resync_scan_bytes: 64 << 20,
    max_mdat_ranges_per_fragment: 1 << 16,
    max_top_level_boxes: 1 << 20,
};
let mut stage = CmafMuxStage::new(
    transmux::rtp::VIDEO_CLOCK_TIMESCALE,
    FragmentCut::OnFlush,
    1,
    limits,
);
let cmaf = mux(&mut stage, &events, &mut specs);
assert!(specs.len() >= 2, "an H.264 video and an AAC audio track");
let bytes: usize = cmaf
    .iter()
    .map(|output| match output {
        MuxOutput::Init(b) | MuxOutput::Bytes(b) => b.len(),
        MuxOutput::Segment(s) => s.bytes.len(),
        _ => 0,
    })
    .sum();
assert!(bytes > 1000);

let mut log = transmux::segment_log::SegmentSummaryLog::with_capacity(transmux::segment_log::LogCapacity::Unbounded);
for output in &cmaf {
    if let MuxOutput::Segment(segment) = output {
        log.push(segment).unwrap();
    }
}
let mpd = DashPackager::new(core::time::Duration::from_secs(2)).render(&specs, &log).unwrap();
assert!(mpd.contains("<MPD"));

// And back: the TS muxer stage is the byte-level inverse of the demuxer.
let mut ts_specs = Vec::new();
let mut stage = TsMuxStage::new(Some(transmux::DEFAULT_PSI_INTERVAL), u64::MAX, std::time::Duration::from_secs(10));
let out = mux(&mut stage, &events, &mut ts_specs);
let mut ts_again = Vec::new();
for item in out {
    if let MuxOutput::Bytes(chunk) = item {
        ts_again.extend_from_slice(&chunk);
    }
}
let added = demux(&ts_again)
    .iter()
    .filter(|event| matches!(event, DemuxEvent::TrackAdded(_)))
    .count();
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
      --key <KID>:<KEY>       16-byte KID and key as 32 hex digits each, repeatable, only with --decrypt
      --damaged-units <POLICY>  TS units that lost packets or ended short: drop (default) or deliver-flagged
```

Every input is streamed: the CLI drives the container's streaming demux stage and writes each muxer output unit as it is produced, so neither the source nor the output has to fit in memory. `--format cmaf` cuts a fragment at the first anchor keyframe at or after `--segment-duration`, so a large file converts in bounded memory; an input shorter than one segment is one fragment, as before. `-` reads standard input and `-o -` writes the single binary formats to standard output; progressive MP4 needs a seekable input and output.

An opaque data track crosses container families only when mapped: `--data-identity <track>=ts:<stream_type>[:<descriptors-hex>]` (or `mp4:<handler>:<sample-entry-hex>`, `matroska:<codec_id>[:<codec-private-hex>]`) builds the `DataIdentityMap` a `DataIdentityStage` applies before the muxer; without it, a muxer of another family refuses the track with `DataIdentityMismatch` instead of dropping it silently.

Input detection uses `container-probe`, which scores structural evidence over the leading bytes (MPEG-TS including 192-byte M2TS and mid-packet captures, ISOBMFF, MPEG-PS, WebM and Matroska, FLV). A container it recognises but this CLI has no demuxer for (MXF, WAV, Ogg, ADTS, MP3, Annex B) is reported as unsupported, and an inconclusive probe asks for the format to be given explicitly.

## What is implemented, by area

- **Hub IR** (`ir`): `TrackSpec`, `CodecConfig`, `Sample`, `DemuxEvent`. Sample `dts` and `pts` are absolute `Option<i64>` ticks in the track timescale, `duration` is `Option<u32>`, `data` is `bytes::Bytes`. 33-bit MPEG-2 and 32-bit RTP wrap is unrolled once at the demux edge. Typed ids `ProgramNumber(u16)` and, from `broadcast-core`, `TrackId(u32)`; `TrackSpec::source_pid` is `Option<mpeg_ts::pid::Pid>`. `TrackSpec::display: Option<DisplayGeometry>` carries a video track's display geometry (coded size and the cropped output rectangle `output_rect` (H.264 frame cropping / H.265 conformance window), plus the H.265 `default_display_rect` suggestion; the SPS VUI sample aspect ratio as a typed `AspectRatioIdc` (the coded facts — `AspectRatioIdc`, `PictureRect`, the colour codes — live in `broadcast-bitstream::facts`) with `sample_aspect_ratio() -> Option<(u16, u16)>`; `overscan_appropriate`; and `video_signal` with `video_format`, the full-range flag and a typed colour description — `ColourPrimaries` / `TransferCharacteristics` / `MatrixCoefficients`, so a player knows BT.709 from BT.601 without guessing, plus `full_range()` and the spec's inferred-default accessors), derived by `TrackSpec::new` from the first SPS in the `avcC`/`hvcC`, so an anamorphic SD picture (SAR 64:45 or 16:11) can be shown at its correct shape. The **per-picture** state is `Sample::display: Option<Arc<DisplayInfo>>` (every video access unit of the TS and PS demuxers carries the geometry of the SPS its slices activate — `None` means "not tracked", never "unchanged"), and a change is announced by `DemuxEvent::DisplayChanged { display, changed: DisplayChangeSet, dts, pts, random_access, .. }`, placed before the first sample that shows the new shape and sharing its `Arc`, preceded by `TrackUpdated` when the codec-config bytes changed at the same access unit; both survive IR transforms and a `media-plane` `Trunk`.
- **Demux:** `StreamingTsDemux` (PPS tracked by id, E-AC-3 waits for a whole access unit, open-GOP random access points marked; an E-AC-3 probe resolves early when its frame chain breaks or after 16 chained frames, and a PID still probing after 512 access units no longer holds back later PIDs, so a damaged capture still yields every track), `Mp4Demux` (the streaming MP4 stage: `seekable` answers byte-range demands itself, `sequential` reads forward-only input in bounded units, both emit `DemuxEvent`s), `StreamingPsDemux` (the streaming MPEG-PS stage over `mpeg_ps::PsScanner`; it holds one PES and one access unit), `MatroskaDemux` (the streaming Matroska/WebM stage over `broadcast_matroska::reader::Reader`: seekable byte ranges or forward-only input, one sample per laced frame), `StreamingFlvDemux`, and RTMP through `rtmp-runtime`'s session engine feeding it. Damaged container units are reported as `DemuxEvent::InputDegraded` carrying an `InputDegradation::MalformedUnit` (and as a `broadcast_core::damage::Damage` through `InputDegradation::damage_kind`); a TS with broken sync bytes, garbage between packets, a truncated tail, transport errors or continuity gaps reports `SyncLoss`, `TruncatedPacket`, `TransportError` or `ContinuityGap`. Each `InputDegraded` event carries the PID and packet index of its entry (TS), so damage on an unused data PID can be told from damage on a kept track. `ContinuityGap` is per PID, payload-bearing non-null packets only, ISO/IEC 13818-1 §2.4.3.3: a counter jump, a same-counter packet that is not a byte-identical repeat (PCR excepted), or any identical repeat beyond the one legal duplicate (one entry per excess packet); a signalled `discontinuity_indicator` suppresses the entry.
- **Mux and packaging:** `CmafMuxStage`, `ProgressiveMuxStage` (with the `PlanPass` that records its sample plan), `TsMuxStage` (the one TS muxer stage), and the incremental muxer stages `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage` (plus the segmenter stages), `HlsPackager`, `StreamingTsHlsSegmenter`, `DashPackager` (static and live, auto `ContentProtection`), `LlDashPackager`, `SmoothPackager`, `build_init_segment`, `build_media_segment`.
- **Live segmenters:** `Segmenter`, `LlHlsSegmenter` (parts before the segment closes, `set_start_time`), `StreamingTsHlsSegmenter` (rolling playlist, `with_start_sequence`, `TsContinuity`, `set_start_time`), `LlSegmenter`.
- **Container boxes (ISO/IEC 14496-12:2026, ISO/IEC 14496-15:2017):** `AVCParameterSampleEntry` (avcp sample entry and `AVCParameterSample`), `TrackReferenceBox` (tref, with `AVCP_REFERENCE_TYPE`), `DataEntry` (url/urn/imdt/snim data entries in dref), `SubSampleInformationBoxV2` and `SubSampleReferenceTableBox` (ssrt), `HEVCSampleEntry::array_completeness_violations`.
- **Transforms:** `test_harness::repackage::Repackage` (a whole-buffer test driver, not public API); the sample stages `RebaseStage`/`OffsetStage`/`GapStage` (timeline conditioning), `TrickPlayStage` (I-frame-only derivation) and `SpliceStage` driven by `SplicePlan` (keyframe-snapped concat/splice).
- **DASH:** `DashPackager` and `LlDashPackager` render the MPD through `broadcast_dash::Mpd::to_xml`. The MPD reader, the `xs:duration` reader and writer, the segment-template grammar and `BaseURL` resolution live in `broadcast-dash` and `dash-runtime`.
- **RTP:** `RtpPacketiserStage`, `packetise_video_sample`, `sdp_media`, `RtpStreamDepacketiser`, `rtp::rescale_ts`, `sdp_track` (module `rtp_sdp`: one SDP media section read as a playable track), `rtp_align::TrackAligner` (RTCP Sender Report A/V alignment, wrap-safe), KLV over RTP.
- **Shared live-pipeline definitions:** `Container` (`Fmp4`, `MpegTs`, `WebVtt`), `audio_profile` (operator-declared HE-AAC profiles and `apply_overrides`), `stitch::Stitcher` (one continuous timeline across reported discontinuities) and the `timeline` jump detector (`JumpDetector`, `TimelineJumpConfig`).
- **Validation:** `validate_init_segment`, `validate_media_segment`, `validate_cmaf_track` yielding `ConformanceIssue` (`Error`, `Warning` or `Info`). CMAF. The fMP4/CMAF this crate writes is accepted by Apple's `mediastreamvalidator` (HLS with fMP4 segments, no MUST-FIX) and read back by GPAC, Bento4 and FFmpeg; `validate_init_segment`, `validate_media_segment` and `validate_cmaf_track` keep as errors and warnings only the constraints a held document states (DASH-IF IOP v4.3, ISO/IEC 14496-12:2026) or that GPAC, FFmpeg and Bento4 all write, and report the shapes the writers differ on as `Info`. ISO/IEC 23000-19 itself is not held beyond partial publisher previews, so no clause of it is claimed; the evidence is `fixtures/mp4/cmaf-tools/PROVENANCE.md` and the tests over it.
- **Caption detection:** `CaptionDetector`, `DetectedCaption` (`Cea608(Cea608Channel)` / `Cea708(u8)`), `declared_caption_services` and `DetectedCaption::declared_language` for CEA-608/708 caption discovery from a video track's PMT loop and sample data (issue #1428).
- **Smooth client helpers:** `isobmff::smooth::{fragment_state, fragment_track_id, fragment_tfxd}` (the client Manifest itself is `broadcast-smooth`'s `SmoothManifest`, including `StreamIndex::same_stream`).
- **Payload plug-ins:** `payload::PayloadRegistry` holds caller-registered `PayloadDecoder`s and runs the first one that claims a data-track sample, rendering named `PayloadValue`s (`payload::PayloadScalar`). The crate ships no plug-in; `media-doctor` carries the MISB ST 0601 one.
- **Helpers:** `frag_offsets` (the single `trun`/`tfhd` sample-offset resolver shared by demux, decrypt and validator), NAL conversion Annex B and length-prefixed, `is_keyframe_nal`.

## Design notes

Container only, never a codec. Sans-IO pull and push APIs, zero-copy sample fan-out (`Bytes`), symmetric `Parse`/`Serialize` for every box with real-fixture round-trip gates, typed errors (`#[non_exhaustive]`, `FieldOverflow` for checked-width fields, `UnsupportedCodec`), large boxes written in the 64-bit `largesize` form past 4 GiB, hostile-input hardening (aggregate `trun` budget, `largesize` truncation guards) with fuzz targets, and content keys wiped on drop. A lexical no-hand-roll guard and a 2^33 clock guard apply.

## Related crates

Depends on `broadcast-common` (`Parse`/`Serialize` and the `Stage` contract), `broadcast-hls`, `isobmff`, `mpeg-ts`, `mpeg-pes`, `mpeg-ps`, `rtp-packet` (RTP and RTCP), `dvb-si` (typed PMT audio metadata) and optionally `container-probe`. Consumed by `media-plane` (IR and `TrackId`), `hls-runtime`, `rtmp-runtime` (dev), `multimux` and `media-doctor`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
