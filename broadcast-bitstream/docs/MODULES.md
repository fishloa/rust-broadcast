# broadcast-bitstream: what each module holds

[broadcast-bitstream README][crate-readme] · [docs.rs](https://docs.rs/broadcast-bitstream) · Other pages: [examples][examples] · [facts only][facts_only] · [standards][editions]

The crate README is [here][crate-readme]. Feature names are in `Cargo.toml`.

- **AV1** (`av1`, `av1`) — `leb128()` and OBU headers with byte-exact
  serializers, the one low-overhead OBU walk (`LowOverheadObus`, bounded
  through `walk_low_overhead`) and the Annex B walker, sequence-header
  colour/bit-depth/operating-point facts, the whole uncompressed frame header
  read with caller-threaded reference state (an unknown reference slot gives
  `None`, never a guess), tile-group byte layouts for `OBU_FRAME` and
  `OBU_TILE_GROUP`, metadata classification and §7.5 random-access
  classification. The walkers report malformed OBUs as `ParseFinding`s.

- **VP9** (`vp9`, `vp9`) — de facto (VP9 spec v0.6, pinned by libvpx test
  vectors) `uncompressed_header()` facts with a required caller-held stream
  state that is updated through `refresh_frame_flags` (an inter frame with an
  unknown reference is an error), and an Annex B superframe index with a
  byte-exact serializer.

- **The bit reader** (`bitreader`) — the owning RBSP reader with `ue(v)` and
  `se(v)` Exp-Golomb decoding, on top of `broadcast_core::bits`.
- **RBSP handling** (`rbsp`) — emulation-prevention byte removal and
  insertion (ITU-T H.264 §7.4.1 / H.265 §7.4.2).
- **NAL units** (`nal`) — `NalCodec`, the H.264/H.265 NAL unit-type enums, key
  frame and random-access classification, the SEI message walk, and the ATSC
  A/53 caption extractor.
- **Stream formats** (`annexb`) — Annex B start-code scanning and the conversion
  to and from the fixed 4-byte length-prefixed form.
- **Access units** (`au`) — the incremental Annex B access-unit splitter.
- **Sequence parameter sets** (`sps`) — the H.264, H.265 and H.266 SPS
  decoders: profile/tier/level, coded dimensions, chroma and bit depth, VUI
  timing (H.265 also from the VPS) and the display facts a player needs.
- **Coded picture facts** (`facts`) — the sample aspect ratio tables, the
  cropping rectangle, the colour description and video signal type, and the
  active-format / bar-data codes as the specifications state them.
- **H.264 slice headers** (`slice_header`, `h264`) — the slice-header prefix,
  the PPS fields it needs, the field/frame classification of one access unit
  that a demuxer pairs coded fields with, and the length of a whole slice header
  (through the start of `slice_data()`); the length functions take a caller-owned
  `scratch: &mut Vec<u8>` for the unescaped bytes.
- **H.265 slice segment headers** (`hevc_slice_header`, `hevc`) — the PPS
  fields the header reads and the length of a slice segment header (through
  `byte_alignment()`), one layer without screen-content coding; verified against
  the clear runs Bento4 and GPAC write under `cbcs` and MPEG's conformance
  files.
- **Interlace facts** (`interlace`) — the scan mode an SPS declares, the
  `pic_struct`/`source_scan_type` timing facts, and the frame/field structure of
  one access unit.
- **Time codes** (`timecode`) — the clock timestamps of the H.265 time code SEI
  message (payloadType 136) and the H.264 picture timing SEI message
  (payloadType 1), as `TimeCodeSei`/`PictureTimingSei` of `ClockTimestamp`s
  (`CountingType`, `CtType`; the H.264 delays and `time_offset` width from the
  parsed SPS).
- **HDR metadata** — the HDR10+ ST 2094-40 model with its parser and serializer
  (`hdr10plus`, `hevc`), and the HDR10 static metadata with its SEI codec
  (`hdr`, `hevc` + `isobmff`); AV1 `OBU_METADATA` walks in `av1::metadata_obus`
  (an `av1C` `configOBUs` or sample), the sequence header's colour description
  in `av1::sequence_colour_config`,
  `HdrStaticMetadata::absorb_av1_obus` and
  `Hdr10PlusMetadata::av1_sample_carries_hdr10plus` (`av1`).
- **RFC 6381 codec strings** (`rfc6381`) — `avc1.PPCCLL`, `hvc1.…`, `vvc1.…`
  and `mp4a.40.<AOT>` built from the fields the caller already decoded.
- **ISOBMFF codec configuration** (`nalu_ext`, `codec_config_ext`,
  `isobmff`) — decode a parameter set or a configuration record from its box
  newtype, format its RFC 6381 string, and build an `avcC` from SPS/PPS,
  `hvcC` from VPS/SPS/PPS or `vvcC` from in-band parameter sets.
- **Frame sync** (`frame`) — `FrameSync`, including `Ac4Sync` for AC-4 frames.
  The NAL layer also exposes `is_vcl_nal`, `parameter_set_is_valid`,
  `MAX_PARAMETER_SET_LEN` and the random-access-point classification.

- **AAC** (`aac_asc`, `aac`) — the `AudioSpecificConfig` decoder-config record
  with its `Parse`/`Serialize` round trip, the HE-AAC SBR/PS signalling, and the
  ADTS header with its parser, builder and header-length helper.
- **AC-3 / E-AC-3** (`ac3_syncframe`, `ac3`) — the syncframe BSI of both
  framings, the frame and access-unit splitters, the `crc2` check, and the
  `dac3`/`dec3` builders behind `isobmff`.
- **AC-4** (`ac4_syncframe`, `ac4`) — the TS 103 190-1 Annex G sync frame
  header, frame splitter and builder, the CRC check and `Ac4FrameTiming::from_dsi`;
  `ac4_toc`, the whole `ac4_toc()` read and written byte for byte
  (`bitstream_version` 0 and 1 from the specification alone, no real stream);
  `ac4_dsi`, the `ac4_dsi_v1()` record and its construction from a TOC.
- **DTS core** (`dts_core`, `dts`) — the core frame header, the frame
  splitter, and the `ddts` builder behind `isobmff`.
- **MPEG-H Audio Stream framing** (`mhas`, `mpegh`) — the MHAS packet walk
  that locates the `mpegh3daConfig()` blob.
- **MPEG-2 video** (`mpeg2`, `h262`, `mpeg2`) — the `sequence_header()`
  picture geometry, the sequence and sequence-display extensions (coded size,
  aspect ratio, frame rate, colour description, intended display rectangle), and
  the `extension_and_user_data(2)` walk that separates picture-level user data
  from the sequence's.
- **MPEG-1/2/2.5 audio** (`mpeg_audio`, `mpeg-audio`) — the MP3/MP2/MP1 frame
  header: version, layer, bitrate, sample rate, channels, frame length and
  samples per frame.
- **AFD and bar data** (`user_data`, no feature) — the T.35 and GA94
  identifiers and the one AFD / bar-data decoder each, shared by the MPEG-2
  picture user data, AVC SEI and HEVC prefix SEI paths.

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/README.md
[editions]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/STANDARDS.md
[examples]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/EXAMPLES.md
[facts_only]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/FACTS-ONLY.md
